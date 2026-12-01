//! Strong sandbox integration tests (Spec §15).
//! On Windows: AppContainer + Job + stdout capture when the host allows profiles.
//! On Linux: Landlock + seccomp Strong profile when the kernel supports Landlock.
//!
//! Tests skip (pass) when the platform cannot provide Strong isolation.

#[cfg(windows)]
#[test]
fn strong_appcontainer_runs_real_command_and_captures_stdout() {
    use command_runner::{CommandProfile, CommandSandboxGrade, ProfileRunner};
    use sha2::{Digest, Sha256};

    if !command_runner::sandbox::appcontainer::appcontainer_available() {
        eprintln!("AppContainer unavailable on this host; skipping Strong integration test");
        return;
    }

    // Use cmd.exe /c echo — always present on Windows.
    let exe = std::path::PathBuf::from(r"C:\Windows\System32\cmd.exe");
    let bytes = std::fs::read(&exe).expect("cmd.exe must exist");
    let mut h = Sha256::new();
    h.update(&bytes);
    let digest = hex::encode(h.finalize());

    let mut profile = CommandProfile::new("strong-cmd-echo", "Strong echo", &exe, &digest);
    profile.sandbox_grade = CommandSandboxGrade::StrongIsolated;
    // LPAC: no package capabilities (default empty list).
    profile.allowed_args_template = vec!["/c".into(), "echo".into(), "porygon-strong-ok".into()];

    let runner = command_runner::sandbox::appcontainer::WindowsAppContainerRunner;
    let tmp = tempfile::TempDir::new().unwrap();
    let evidence = runner
        .execute_profile(&profile, tmp.path(), &["/c", "echo", "porygon-strong-ok"])
        .expect("Strong AppContainer execution must succeed when available");

    assert_eq!(evidence.exit_code, Some(0), "cmd /c echo should exit 0");
    assert_eq!(evidence.sandbox_grade, CommandSandboxGrade::StrongIsolated);
    // Evidence stores only digest + length (not raw bytes) — Spec §15.
    assert!(
        evidence.stdout_bytes_len > 0,
        "captured stdout must be non-empty"
    );
    assert_eq!(evidence.stdout_digest.len(), 64);
    // Expected: "porygon-strong-ok\r\n" (cmd.exe)
    let expected = b"porygon-strong-ok\r\n";
    let mut h = Sha256::new();
    h.update(expected);
    let expected_digest = hex::encode(h.finalize());
    assert_eq!(
        evidence.stdout_digest, expected_digest,
        "stdout digest must match cmd /c echo payload"
    );
}

#[cfg(windows)]
#[test]
fn strong_appcontainer_unknown_capability_fails_closed() {
    use command_runner::{CommandProfile, CommandSandboxGrade, ProfileRunner};
    use sha2::{Digest, Sha256};

    if !command_runner::sandbox::appcontainer::appcontainer_available() {
        return;
    }

    let exe = std::path::PathBuf::from(r"C:\Windows\System32\cmd.exe");
    let bytes = std::fs::read(&exe).unwrap();
    let mut h = Sha256::new();
    h.update(&bytes);
    let digest = hex::encode(h.finalize());

    let mut profile = CommandProfile::new("strong-bad-cap", "Bad cap", &exe, &digest);
    profile.sandbox_grade = CommandSandboxGrade::StrongIsolated;
    profile.appcontainer_capabilities = vec!["notARealCapabilityName".into()];

    let runner = command_runner::sandbox::appcontainer::WindowsAppContainerRunner;
    let tmp = tempfile::TempDir::new().unwrap();
    let res = runner.execute_profile(&profile, tmp.path(), &["/c", "echo", "x"]);
    assert!(
        res.is_err(),
        "unknown capability must fail closed before spawn"
    );
}

#[cfg(windows)]
#[test]
fn strong_lpac_is_default_empty_capabilities() {
    use command_runner::sandbox::appcontainer::CapabilitySidList;
    let list = CapabilitySidList::resolve(&[]).unwrap();
    assert!(list.is_lpac(), "empty capability list must be LPAC");
}

#[cfg(target_os = "linux")]
#[test]
fn strong_landlock_seccomp_runs_real_command() {
    use command_runner::{CommandProfile, CommandSandboxGrade, ProfileRunner};
    use platform_fs::isolation::{IsolationGrade, available_grade};
    use sha2::{Digest, Sha256};

    if available_grade() != IsolationGrade::StrongIsolated {
        eprintln!("Landlock+seccomp unavailable; skipping Linux Strong integration test");
        return;
    }

    let exe = std::path::PathBuf::from("/bin/echo");
    if !exe.exists() {
        return;
    }
    let bytes = std::fs::read(&exe).unwrap();
    let mut h = Sha256::new();
    h.update(&bytes);
    let digest = hex::encode(h.finalize());

    let mut profile = CommandProfile::new("strong-echo", "Strong echo", &exe, &digest);
    profile.sandbox_grade = CommandSandboxGrade::StrongIsolated;
    profile.allowed_args_template = vec!["porygon-strong-ok".into()];

    let runner = command_runner::sandbox::linux::LinuxSandboxRunner;
    let tmp = tempfile::TempDir::new().unwrap();
    // Copy echo into tmp so Landlock (allowed_root=tmp) can still exec it?
    // Landlock restricts to working_dir; exe must live under allowed root.
    // Place a copy under tmp.
    let local_exe = tmp.path().join("echo");
    std::fs::copy(&exe, &local_exe).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&local_exe, std::fs::Permissions::from_mode(0o755));
    }
    let bytes = std::fs::read(&local_exe).unwrap();
    let mut h = Sha256::new();
    h.update(&bytes);
    let digest2 = hex::encode(h.finalize());
    profile.executable_path = local_exe;
    profile.expected_sha256 = digest2;

    let evidence = runner
        .execute_profile(&profile, tmp.path(), &["porygon-strong-ok"])
        .expect("Linux Strong execution must succeed when Landlock+seccomp available");

    assert_eq!(evidence.exit_code, Some(0));
    assert_eq!(evidence.sandbox_grade, CommandSandboxGrade::StrongIsolated);
    assert!(
        evidence.stdout_bytes_len > 0,
        "captured stdout must be non-empty"
    );
    let expected = b"porygon-strong-ok\n";
    let mut h = Sha256::new();
    h.update(expected);
    let expected_digest = hex::encode(h.finalize());
    assert_eq!(
        evidence.stdout_digest, expected_digest,
        "stdout digest must match /bin/echo payload"
    );
}
