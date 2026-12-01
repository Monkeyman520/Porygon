use daemon::DaemonCoordinator;
use daemon::backup::export::BackupExporter;
use daemon::backup::manifest::BackupManifest;
use daemon::backup::restore::BackupRestorer;
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, clap::Args)]
pub struct BackupArgs {
    #[command(subcommand)]
    pub command: BackupSubcommand,
}

#[derive(Debug, clap::Subcommand)]
pub enum BackupSubcommand {
    /// Create a point-in-time signed backup via the running daemon Control IPC
    Create {
        #[arg(long)]
        target_dir: PathBuf,
        #[arg(long)]
        passphrase: String,
        #[arg(long)]
        control_endpoint: Option<String>,
        #[arg(long, default_value = "control-operator")]
        principal: String,
    },
    /// Verify a backup archive into an isolated quarantine directory via Control IPC
    Verify {
        #[arg(long)]
        backup_dir: PathBuf,
        #[arg(long)]
        quarantine_dir: PathBuf,
        #[arg(long)]
        passphrase: String,
        #[arg(long)]
        control_endpoint: Option<String>,
        #[arg(long, default_value = "control-operator")]
        principal: String,
    },
    /// Offline restore from a verified backup archive into a destination directory
    Restore {
        #[arg(long)]
        backup_dir: PathBuf,
        #[arg(long)]
        quarantine_dir: PathBuf,
        #[arg(long)]
        dest_dir: PathBuf,
        #[arg(long)]
        passphrase: String,
        /// Path to the daemon's persisted audit HMAC key file (or hex string)
        #[arg(long)]
        audit_hmac_key_hex: String,
    },
}

impl BackupArgs {
    pub fn run(&self) -> Result<(), Box<dyn std::error::Error>> {
        match &self.command {
            BackupSubcommand::Create {
                target_dir,
                passphrase,
                control_endpoint,
                principal,
            } => {
                let endpoint = control_endpoint
                    .clone()
                    .or_else(|| std::env::var("PORYGON_CONTROL_ENDPOINT").ok())
                    .unwrap_or_else(crate::commands::project::default_control_endpoint);
                let client = crate::client::ControlClient::new(&endpoint, principal);
                let manifest = client.backup_create(target_dir, passphrase)?;
                println!("{}", serde_json::to_string_pretty(&manifest)?);
                Ok(())
            }
            BackupSubcommand::Verify {
                backup_dir,
                quarantine_dir,
                passphrase,
                control_endpoint,
                principal,
            } => {
                let endpoint = control_endpoint
                    .clone()
                    .or_else(|| std::env::var("PORYGON_CONTROL_ENDPOINT").ok())
                    .unwrap_or_else(crate::commands::project::default_control_endpoint);
                let client = crate::client::ControlClient::new(&endpoint, principal);
                let manifest = client.backup_verify(backup_dir, quarantine_dir, passphrase)?;
                println!("{}", serde_json::to_string_pretty(&manifest)?);
                Ok(())
            }
            BackupSubcommand::Restore {
                backup_dir,
                quarantine_dir,
                dest_dir,
                passphrase,
                audit_hmac_key_hex,
            } => {
                let audit_key = hex::decode(audit_hmac_key_hex)?;
                use sha2::{Digest, Sha256};
                let mut h = Sha256::new();
                h.update(b"porygon-backup-signing-key-v1:");
                h.update(&audit_key);
                let signing_key = h.finalize().to_vec();
                let manifest = BackupCommand::restore_backup(
                    backup_dir,
                    quarantine_dir,
                    dest_dir,
                    passphrase,
                    &signing_key,
                    &audit_key,
                )?;
                println!("{}", serde_json::to_string_pretty(&manifest)?);
                Ok(())
            }
        }
    }
}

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
