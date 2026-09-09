use crate::backup::key_wrap::WrappedKeyBundle;
use crate::backup::manifest::{BackupFileEntry, BackupManifest};
use crate::coordinator::DaemonCoordinator;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use thiserror::Error;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

#[derive(Debug, Error)]
pub enum ExportError {
    #[error("I/O error during backup export: {0}")]
    Io(#[from] io::Error),
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("State store error: {0}")]
    StateStore(#[from] state_store::StateStoreError),
    #[error("Key wrapping error: {0}")]
    KeyWrap(#[from] crate::backup::key_wrap::KeyWrapError),
    #[error("Serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
}

/// Backup exporter creating a point-in-time snapshot with online SQLite backup,
/// referenced encrypted blobs, portable wrapped keys, and signed manifest (Spec §19, §24, AE11).
pub struct BackupExporter;

impl BackupExporter {
    pub fn export_backup(
        coordinator: &DaemonCoordinator,
        db_path: &Path,
        blob_root_dir: &Path,
        export_target_dir: &Path,
        master_keys_plaintext: &[u8],
        passphrase: &str,
        signing_key: &[u8],
    ) -> Result<BackupManifest, ExportError> {
        fs::create_dir_all(export_target_dir)?;
        let backup_blobs_dir = export_target_dir.join("blobs");
        fs::create_dir_all(&backup_blobs_dir)?;

        let backup_id = format!("backup-{}", uuid::Uuid::now_v7());

        // 1. Advance database epoch atomically through coordinator state store
        let epoch_nonce = format!("epoch-nonce-{}", uuid::Uuid::now_v7());
        let database_epoch = coordinator
            .state_writer()
            .advance_database_epoch(&epoch_nonce)?;

        // 2. Perform SQLite online backup using rusqlite backup API
        let sqlite_target_file = export_target_dir.join("state_snapshot.db");
        {
            let src_conn = rusqlite::Connection::open(db_path)?;
            let mut dst_conn = rusqlite::Connection::open(&sqlite_target_file)?;

            let backup = rusqlite::backup::Backup::new(&src_conn, &mut dst_conn)?;
            backup.run_to_completion(5, std::time::Duration::from_millis(50), None)?;
        }

        let sqlite_snapshot_sha256 = compute_file_sha256(&sqlite_target_file)?;

        // 3. Query audit checkpoint state
        let (audit_checkpoint_seq, audit_checkpoint_hash) = {
            let reader = coordinator.state_writer().open_reader()?;
            let mut stmt = reader.prepare(
                "SELECT sequence, hash FROM audit_events ORDER BY sequence DESC LIMIT 1",
            )?;
            let mut rows = stmt.query([])?;
            if let Some(r) = rows.next()? {
                (r.get::<_, i64>(0)? as u64, r.get::<_, String>(1)?)
            } else {
                (
                    0,
                    "0000000000000000000000000000000000000000000000000000000000000000".to_string(),
                )
            }
        };

        // 4. Collect referenced blobs recursively (supporting project subdirectories)
        let mut file_entries = Vec::new();
        if blob_root_dir.exists() {
            let mut files_to_copy = Vec::new();
            collect_files_recursive(blob_root_dir, &mut files_to_copy)?;

            for src_path in files_to_copy {
                let rel = src_path.strip_prefix(blob_root_dir).unwrap_or(&src_path);
                // Preserve project-relative path
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                let target_path = backup_blobs_dir.join(rel);

                if let Some(parent) = target_path.parent() {
                    fs::create_dir_all(parent)?;
                }

                fs::copy(&src_path, &target_path)?;

                let sha256 = compute_file_sha256(&target_path)?;
                let size = fs::metadata(&target_path)?.len();

                file_entries.push(BackupFileEntry {
                    relative_path: format!("blobs/{rel_str}"),
                    sha256_hex: sha256,
                    size_bytes: size,
                });
            }
        }

        // Sort entries deterministically
        file_entries.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));

        // 5. Wrap real master recovery keys with passphrase (Spec §19)
        let wrapped_keys = WrappedKeyBundle::wrap_keys(master_keys_plaintext, passphrase)?;

        let now = OffsetDateTime::now_utc()
            .format(&Rfc3339)
            .unwrap_or_default();

        let mut manifest = BackupManifest {
            schema_version: BackupManifest::CURRENT_SCHEMA_VERSION.to_string(),
            backup_id,
            database_epoch,
            epoch_nonce,
            audit_checkpoint_sequence: audit_checkpoint_seq,
            audit_checkpoint_hash,
            sqlite_snapshot_sha256,
            files: file_entries,
            wrapped_keys,
            created_at: now,
            manifest_signature_hex: String::new(),
        };

        // 6. Sign manifest with HMAC-SHA256
        let digest = manifest.compute_digest();
        let mut mac = hmac::Hmac::<Sha256>::new_from_slice(signing_key).map_err(|e| {
            ExportError::KeyWrap(crate::backup::key_wrap::KeyWrapError::Encryption(
                e.to_string(),
            ))
        })?;
        use hmac::Mac;
        mac.update(digest.as_bytes());
        manifest.manifest_signature_hex = hex::encode(mac.finalize().into_bytes());

        // Write manifest to export directory
        let manifest_json = serde_json::to_string_pretty(&manifest)?;
        fs::write(export_target_dir.join("manifest.json"), manifest_json)?;

        Ok(manifest)
    }
}

fn collect_files_recursive(dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    if dir.is_dir() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.is_dir() {
                collect_files_recursive(&path, out)?;
            } else if path.is_file() {
                out.push(path);
            }
        }
    }
    Ok(())
}

fn compute_file_sha256(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}
