use command_runner::{CommandProfile, CommandSandboxGrade, ProfileRunner};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

#[test]
fn test_sandbox_isolation_and_evidence_generation() {
    let tmp = TempDir::new().unwrap();

    // Use git or system executable as a real target binary
    let git_path = if cfg!(windows) {
        let p = std::path::PathBuf::from(r"C:\Program Files\Git\bin\git.exe");
        if p.exists() {
            p
        } else {
            std::path::PathBuf::from(r"C:\Windows\System32\cmd.exe")
        }
    } else {
        std::path::PathBuf::from("/usr/bin/git")
    };

    let bin_bytes =
        std::fs::read(&git_path).expect("Target executable must exist for execution test");
    let mut hasher = Sha256::new();
    hasher.update(&bin_bytes);
    let expected_sha256 = hex::encode(hasher.finalize());

    let mut profile = CommandProfile::new(
        "prof-git-version",
        "Git Version Validator",
        &git_path,
        &expected_sha256,
    );
    profile.allowed_args_template = vec!["version".to_string()];
    // Job Object is process-tree containment only (Spec §15); not Strong.
    #[cfg(windows)]
    {
        profile.sandbox_grade = CommandSandboxGrade::ProcessTreeContained;
    }
    #[cfg(not(windows))]
    {
        profile.sandbox_grade = CommandSandboxGrade::CompatibilityMode;
    }

    #[cfg(windows)]
    let runner: Box<dyn ProfileRunner> =
        Box::new(command_runner::sandbox::windows::WindowsJobRunner);
    #[cfg(not(windows))]
    let runner: Box<dyn ProfileRunner> =
        Box::new(command_runner::sandbox::fallback::FallbackRunner);

    let evidence = runner
        .execute_profile(&profile, tmp.path(), &["version"])
        .unwrap();

    // Verify evidence fields
    assert_eq!(evidence.profile_id, "prof-git-version");
    assert_eq!(evidence.exit_code, Some(0));
    assert!(evidence.stdout_bytes_len > 0);
    assert!(!evidence.stdout_digest.is_empty());
    assert!(!evidence.stderr_digest.is_empty());

    #[cfg(windows)]
    assert_eq!(
        evidence.sandbox_grade,
        CommandSandboxGrade::ProcessTreeContained
    );

    let evidence_digest = evidence.compute_evidence_digest();
    assert_eq!(evidence_digest.len(), 64);
}
