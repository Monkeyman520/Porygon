use daemon::DaemonCoordinator;
use daemon::backup::export::BackupExporter;
use daemon::backup::manifest::BackupManifest;
use daemon::backup::restore::BackupRestorer;
use std::path::Path;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum BackupCommandError {
    #[error("Export error: {0}")]
    Export(#[from] daemon::backup::export::ExportError),
    #[error("Restore error: {0}")]
    Restore(#[from] daemon::backup::restore::RestoreError),
    #[error("Verification failed: {0}")]
    Verification(String),
}

/// CLI backup commands: create, verify, and restore (Spec §19, §21.2, T0018).
pub struct BackupCommand;

impl BackupCommand {
    /// Creates a complete point-in-time signed backup snapshot.
    pub fn create_backup(
        coordinator: &DaemonCoordinator,
        db_path: &Path,
        blob_root_dir: &Path,
        export_target_dir: &Path,
        master_keys_plaintext: &[u8],
        passphrase: &str,
        signing_key: &[u8],
    ) -> Result<BackupManifest, BackupCommandError> {
        let manifest = BackupExporter::export_backup(
            coordinator,
            db_path,
            blob_root_dir,
            export_target_dir,
            master_keys_plaintext,
            passphrase,
            signing_key,
        )?;
        Ok(manifest)
    }

    /// Performs offline integrity verification of a backup snapshot in an isolated quarantine directory.
    pub fn verify_backup(
        backup_source_dir: &Path,
        quarantine_dir: &Path,
        passphrase: &str,
        signing_key: &[u8],
        audit_hmac_key: &[u8],
    ) -> Result<BackupManifest, BackupCommandError> {
        let (manifest, _) = BackupRestorer::restore_into_quarantine(
            backup_source_dir,
            quarantine_dir,
            passphrase,
            signing_key,
            audit_hmac_key,
        )?;
        Ok(manifest)
    }

    /// Restores a backup snapshot into a quarantine directory, verifies it, and activates it into production.
    pub fn restore_backup(
        backup_source_dir: &Path,
        quarantine_dir: &Path,
        production_dest_dir: &Path,
        passphrase: &str,
        signing_key: &[u8],
        audit_hmac_key: &[u8],
    ) -> Result<BackupManifest, BackupCommandError> {
        let (manifest, _) = BackupRestorer::restore_into_quarantine(
            backup_source_dir,
            quarantine_dir,
            passphrase,
            signing_key,
            audit_hmac_key,
        )?;

        BackupRestorer::activate_quarantine(quarantine_dir, production_dest_dir)?;
        Ok(manifest)
    }
}
