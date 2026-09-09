use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ServiceStatus {
    Installed,
    Running,
    Stopped,
    NotInstalled,
}

#[derive(Debug, Error)]
pub enum InstallerError {
    #[error("I/O error during service management: {0}")]
    Io(#[from] std::io::Error),
    #[error("Systemd error: {0}")]
    Systemd(#[from] crate::service::systemd::SystemdError),
    #[error("Execution error: {0}")]
    Execution(String),
}

/// Cross-platform automated service installer commands (Spec §24, T0018).
pub struct ServiceInstaller;

impl ServiceInstaller {
    /// Installs daemon background service.
    pub fn install(
        home_dir: &Path,
        daemon_bin: &Path,
        working_dir: &Path,
    ) -> Result<PathBuf, InstallerError> {
        #[cfg(unix)]
        {
            let p = crate::service::systemd::SystemdManager::install_unit(
                home_dir,
                daemon_bin,
                working_dir,
            )?;
            Ok(p)
        }
        #[cfg(windows)]
        {
            // On Windows, record per-user service configuration file in AppData
            let config_dir = home_dir.join("AppData").join("Local").join("Porygon");
            std::fs::create_dir_all(&config_dir)?;
            let service_spec_file = config_dir.join("service.json");
            let cmd =
                crate::service::windows_service::WindowsServiceManager::generate_run_key_command(
                    daemon_bin,
                );
            let spec = serde_json::json!({
                "service_name": crate::service::windows_service::WindowsServiceManager::SERVICE_NAME,
                "display_name": crate::service::windows_service::WindowsServiceManager::DISPLAY_NAME,
                "command": cmd,
                "working_dir": working_dir.to_string_lossy(),
                "status": "INSTALLED"
            });
            std::fs::write(
                &service_spec_file,
                serde_json::to_string_pretty(&spec).unwrap(),
            )?;
            Ok(service_spec_file)
        }
    }

    /// Uninstalls daemon background service.
    pub fn uninstall(home_dir: &Path) -> Result<(), InstallerError> {
        #[cfg(unix)]
        {
            crate::service::systemd::SystemdManager::uninstall_unit(home_dir)?;
            Ok(())
        }
        #[cfg(windows)]
        {
            let service_spec_file = home_dir
                .join("AppData")
                .join("Local")
                .join("Porygon")
                .join("service.json");
            if service_spec_file.exists() {
                std::fs::remove_file(service_spec_file)?;
            }
            Ok(())
        }
    }

    /// Checks the current service status.
    pub fn status(home_dir: &Path) -> ServiceStatus {
        #[cfg(unix)]
        {
            let unit_path = crate::service::systemd::SystemdManager::default_unit_path(home_dir);
            if unit_path.exists() {
                ServiceStatus::Installed
            } else {
                ServiceStatus::NotInstalled
            }
        }
        #[cfg(windows)]
        {
            let service_spec_file = home_dir
                .join("AppData")
                .join("Local")
                .join("Porygon")
                .join("service.json");
            if service_spec_file.exists() {
                ServiceStatus::Installed
            } else {
                ServiceStatus::NotInstalled
            }
        }
    }
}
