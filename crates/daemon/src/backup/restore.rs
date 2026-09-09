use crate::backup::manifest::BackupManifest;
use sha2::{Digest, Sha256};
use state_store::compute_event_hash;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum RestoreError {
    #[error("I/O error during restore: {0}")]
    Io(#[from] io::Error),
    #[error("Manifest error: {0}")]
    Manifest(#[from] crate::backup::manifest::ManifestError),
    #[error("Key unwrap error: {0}")]
    KeyWrap(#[from] crate::backup::key_wrap::KeyWrapError),
    #[error("SQLite error during restore: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error(
        "Database epoch mismatch or rollback detected: manifest epoch {manifest_epoch}, db epoch {db_epoch}"
    )]
    EpochRollbackDetected { manifest_epoch: u64, db_epoch: u64 },
    #[error(
        "Tamper detected: file '{path}' checksum mismatch (expected {expected}, actual {actual})"
    )]
    FileTampered {
        path: String,
        expected: String,
        actual: String,
    },
    #[error(
        "Audit hash chain verification failed at sequence {sequence}: expected {expected}, computed {actual}"
    )]
    AuditChainBroken {
        sequence: u64,
        expected: String,
        actual: String,
    },
    #[error("Quarantine activation failed: destination '{0}' already exists and is non-empty")]
    DestinationNotEmpty(String),
}

/// Offline restore manager (Spec §19, §24, AE11).
/// Restores into an empty quarantine directory, verifies blob digests, full audit hash chain,
/// and database epoch before allowing atomic activation.
pub struct BackupRestorer;

impl BackupRestorer {
    /// Step 1: Restores backup into an isolated quarantine staging directory and verifies integrity.
    /// Returns the verified manifest and unwrapped recovery keys.
    pub fn restore_into_quarantine(
        backup_source_dir: &Path,
        quarantine_dir: &Path,
        passphrase: &str,
        signing_key: &[u8],
        audit_hmac_key: &[u8],
    ) -> Result<(BackupManifest, Vec<u8>), RestoreError> {
        if quarantine_dir.exists() {
            fs::remove_dir_all(quarantine_dir)?;
        }
        fs::create_dir_all(quarantine_dir)?;

        // 1. Read and deserialize manifest
        let manifest_path = backup_source_dir.join("manifest.json");
        let manifest_bytes = fs::read(&manifest_path)?;
        let manifest: BackupManifest = serde_json::from_slice(&manifest_bytes).map_err(|e| {
            RestoreError::Manifest(crate::backup::manifest::ManifestError::Serialization(e))
        })?;

        // 2. Verify manifest cryptographic signature
        manifest.verify_signature(signing_key)?;

        // 3. Verify and unwrap master recovery keys using passphrase
        let unwrapped_keys = manifest.wrapped_keys.unwrap_keys(passphrase)?;

        // 4. Restore and verify SQLite snapshot
        let sqlite_snapshot_src = backup_source_dir.join("state_snapshot.db");
        let sqlite_quarantine_dst = quarantine_dir.join("state.db");
        fs::copy(&sqlite_snapshot_src, &sqlite_quarantine_dst)?;

        let actual_sqlite_sha256 = compute_file_sha256(&sqlite_quarantine_dst)?;
        if actual_sqlite_sha256 != manifest.sqlite_snapshot_sha256 {
            return Err(RestoreError::FileTampered {
                path: "state.db".to_string(),
                expected: manifest.sqlite_snapshot_sha256.clone(),
                actual: actual_sqlite_sha256,
            });
        }

        // 5. Open quarantine SQLite connection and verify database epoch
        {
            let conn = rusqlite::Connection::open(&sqlite_quarantine_dst)?;
            let mut stmt =
                conn.prepare("SELECT epoch_counter, epoch_nonce FROM database_epoch WHERE id = 1")?;
            let (db_epoch, db_nonce): (i64, String) =
                stmt.query_row([], |r| Ok((r.get(0)?, r.get(1)?)))?;

            if db_epoch as u64 != manifest.database_epoch {
                return Err(RestoreError::EpochRollbackDetected {
                    manifest_epoch: manifest.database_epoch,
                    db_epoch: db_epoch as u64,
                });
            }

            if db_nonce != manifest.epoch_nonce {
                return Err(RestoreError::FileTampered {
                    path: "database_epoch_nonce".to_string(),
                    expected: manifest.epoch_nonce.clone(),
                    actual: db_nonce,
                });
            }

            // 6. Verify the COMPLETE audit event hash chain from sequence 1 to latest (Spec §24, R28)
            let mut audit_stmt = conn.prepare(
                "SELECT sequence, event_type, payload_json, prev_hash, hash
                 FROM audit_events ORDER BY sequence ASC",
            )?;

            let mut prev_expected_hash = state_store::GENESIS_HASH.to_string();
            let mut rows = audit_stmt.query([])?;

            while let Some(r) = rows.next()? {
                let seq: u64 = r.get::<_, i64>(0)? as u64;
                let event_type: String = r.get(1)?;
                let payload: String = r.get(2)?;
                let prev_hash_in_row: String = r.get(3)?;
                let stored_hash: String = r.get(4)?;

                if prev_hash_in_row != prev_expected_hash {
                    return Err(RestoreError::AuditChainBroken {
                        sequence: seq,
                        expected: prev_expected_hash,
                        actual: prev_hash_in_row,
                    });
                }

                let computed_hash = compute_event_hash(
                    audit_hmac_key,
                    &prev_expected_hash,
                    seq,
                    &event_type,
                    &payload,
                );
                if stored_hash != computed_hash {
                    return Err(RestoreError::AuditChainBroken {
                        sequence: seq,
                        expected: computed_hash,
                        actual: stored_hash,
                    });
                }

                prev_expected_hash = stored_hash;
            }

            // If checkpoint sequence is recorded in manifest, verify hash matches
            if manifest.audit_checkpoint_sequence > 0 {
                if prev_expected_hash != manifest.audit_checkpoint_hash {
                    return Err(RestoreError::FileTampered {
                        path: format!(
                            "audit_checkpoint_seq_{}",
                            manifest.audit_checkpoint_sequence
                        ),
                        expected: manifest.audit_checkpoint_hash.clone(),
                        actual: prev_expected_hash,
                    });
                }
            }
        }

        // 7. Restore and verify every referenced blob in the manifest
        for file_entry in &manifest.files {
            let src_file = backup_source_dir.join(&file_entry.relative_path);
            let dst_file = quarantine_dir.join(&file_entry.relative_path);

            if let Some(parent) = dst_file.parent() {
                fs::create_dir_all(parent)?;
            }

            fs::copy(&src_file, &dst_file)?;

            let actual_sha256 = compute_file_sha256(&dst_file)?;
            if actual_sha256 != file_entry.sha256_hex {
                return Err(RestoreError::FileTampered {
                    path: file_entry.relative_path.clone(),
                    expected: file_entry.sha256_hex.clone(),
                    actual: actual_sha256,
                });
            }
        }

        Ok((manifest, unwrapped_keys))
    }

    /// Step 2: Atomically activates a validated quarantine directory into the destination production path.
    /// Invariant: Fails closed if production destination exists and is non-empty.
    pub fn activate_quarantine(
        quarantine_dir: &Path,
        production_dest_dir: &Path,
    ) -> Result<(), RestoreError> {
        if production_dest_dir.exists() {
            let entries = fs::read_dir(production_dest_dir)?;
            if entries.count() > 0 {
                return Err(RestoreError::DestinationNotEmpty(
                    production_dest_dir.to_string_lossy().to_string(),
                ));
            }
            fs::remove_dir(production_dest_dir)?;
        }

        // Atomic directory rename from quarantine to production
        fs::rename(quarantine_dir, production_dest_dir)?;
        Ok(())
    }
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
