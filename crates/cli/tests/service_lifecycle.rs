#![allow(unused)]
use cli::service::installer::{ServiceInstaller, ServiceStatus};
use cli::service::systemd::SystemdManager;
use cli::service::windows_service::WindowsServiceManager;
use std::fs;
use std::path::PathBuf;
use tempfile::TempDir;

#[test]
fn test_service_lifecycle_install_and_uninstall() {
    let tmp = TempDir::new().unwrap();
    let home_dir = tmp.path().join("home");
    let working_dir = tmp.path().join("work");
    let daemon_bin = tmp.path().join("bin").join("porygon-daemon.exe");

    fs::create_dir_all(&home_dir).unwrap();
    fs::create_dir_all(&working_dir).unwrap();
    fs::create_dir_all(daemon_bin.parent().unwrap()).unwrap();
    fs::write(&daemon_bin, b"fake-bin").unwrap();

    // 1. Initial status: Not installed
    let status_init = ServiceInstaller::status(&home_dir);
    assert_eq!(status_init, ServiceStatus::NotInstalled);

    // 2. Install service
    let installed_file = ServiceInstaller::install(&home_dir, &daemon_bin, &working_dir).unwrap();
    assert!(installed_file.exists());

    let status_installed = ServiceInstaller::status(&home_dir);
    assert_eq!(status_installed, ServiceStatus::Installed);

    // 3. Acceptance criterion 1:
    // Installing the service ensures that the daemon launches automatically upon user login
    // without showing an interactive console window.
    let run_cmd = WindowsServiceManager::generate_run_key_command(&daemon_bin);
    assert!(run_cmd.contains("--background"));
    assert!(run_cmd.contains("--no-console"));

    let unit_content = SystemdManager::generate_unit(&daemon_bin, &working_dir);
    assert!(unit_content.contains("WantedBy=default.target"));
    assert!(unit_content.contains("Restart=on-failure"));

    // 4. Uninstall service
    ServiceInstaller::uninstall(&home_dir).unwrap();
    assert!(!installed_file.exists());

    let status_after = ServiceInstaller::status(&home_dir);
    assert_eq!(status_after, ServiceStatus::NotInstalled);
}
