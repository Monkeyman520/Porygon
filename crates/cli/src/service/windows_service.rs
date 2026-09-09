use std::path::Path;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum WindowsServiceError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Service control manager error: {0}")]
    Scm(String),
}

/// Windows background service installer and configuration helper (Spec §24).
pub struct WindowsServiceManager;

impl WindowsServiceManager {
    pub const SERVICE_NAME: &'static str = "PorygonDaemon";
    pub const DISPLAY_NAME: &'static str = "Porygon Unified Durable Tool Runtime Daemon";

    /// Constructs the Service Control Manager install command string or registry parameters.
    pub fn format_sc_create_command(daemon_bin: &Path) -> String {
        format!(
            r#"sc.exe create "{}" binPath= "{}" start= delayed-auto DisplayName= "{}""#,
            Self::SERVICE_NAME,
            daemon_bin.display(),
            Self::DISPLAY_NAME
        )
    }

    /// Constructs the per-user scheduled task/startup run command to run daemon without interactive console.
    pub fn generate_run_key_command(daemon_bin: &Path) -> String {
        format!(
            r#""{}" --background --no-console"#,
            daemon_bin.display()
        )
    }
}
