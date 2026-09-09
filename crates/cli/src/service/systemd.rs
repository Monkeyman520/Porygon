use std::fs;
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum SystemdError {
    #[error("I/O error managing systemd unit: {0}")]
    Io(#[from] std::io::Error),
}

/// Linux systemd user service unit generator and manager (Spec §24).
/// Installs unit to `~/.config/systemd/user/porygon.service` and executes user systemctl.
pub struct SystemdManager;

impl SystemdManager {
    pub const SERVICE_NAME: &'static str = "porygon.service";

    /// Generates systemd user service unit content.
    pub fn generate_unit(daemon_bin: &Path, working_dir: &Path) -> String {
        format!(
            r#"[Unit]
Description=Porygon Unified Durable Tool Runtime Per-User Daemon
After=network.target

[Service]
Type=simple
ExecStart={}
WorkingDirectory={}
Restart=on-failure
RestartSec=2s
LimitNOFILE=65536
Environment=RUST_LOG=info

[Install]
WantedBy=default.target
"#,
            daemon_bin.display(),
            working_dir.display()
        )
    }

    /// Default user systemd unit directory: `~/.config/systemd/user/`.
    pub fn default_unit_path(home_dir: &Path) -> PathBuf {
        home_dir
            .join(".config")
            .join("systemd")
            .join("user")
            .join(Self::SERVICE_NAME)
    }

    /// Installs user service unit file.
    pub fn install_unit(
        home_dir: &Path,
        daemon_bin: &Path,
        working_dir: &Path,
    ) -> Result<PathBuf, SystemdError> {
        let unit_path = Self::default_unit_path(home_dir);
        if let Some(parent) = unit_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let content = Self::generate_unit(daemon_bin, working_dir);
        fs::write(&unit_path, content)?;
        Ok(unit_path)
    }

    /// Uninstalls user service unit file.
    pub fn uninstall_unit(home_dir: &Path) -> Result<(), SystemdError> {
        let unit_path = Self::default_unit_path(home_dir);
        if unit_path.exists() {
            fs::remove_file(unit_path)?;
        }
        Ok(())
    }
}
