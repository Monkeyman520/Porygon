use command_runner::{CommandProfile, CommandSandboxGrade, ProfileError, ProfileRunner};
use sha2::{Digest, Sha256};
use std::fs;
use tempfile::TempDir;

#[test]
fn test_executable_hash_verification_and_tampering_detection() {
    let tmp = TempDir::new().unwrap();
    let bin_path = tmp.path().join("fake_tool.exe");

    let original_content = b"ORIGINAL_VALID_BINARY_BYTES";
    fs::write(&bin_path, original_content).unwrap();

    let mut hasher = Sha256::new();
    hasher.update(original_content);
    let original_sha256 = hex::encode(hasher.finalize());

    let profile = CommandProfile::new("profile-test", "Fake Tool", &bin_path, &original_sha256);

    // 1. Initial verification succeeds
    let verified = profile.verify_executable_integrity().unwrap();
    assert_eq!(verified, original_sha256);

    // 2. Tampering: swap/modify executable on disk
    let modified_content = b"TAMPERED_MALICIOUS_BINARY_BYTES";
    fs::write(&bin_path, modified_content).unwrap();

    // 3. Verification must fail immediately with DigestMismatch
    let err = profile.verify_executable_integrity().unwrap_err();
    match err {
        ProfileError::DigestMismatch {
            expected, actual, ..
        } => {
            assert_eq!(expected, original_sha256);
            assert_ne!(actual, original_sha256);
        }
        other => panic!("Expected DigestMismatch, got {:?}", other),
    }
}

#[test]
fn test_argument_template_strict_validation() {
    let tmp = TempDir::new().unwrap();
    let bin_path = tmp.path().join("tool.exe");
    fs::write(&bin_path, b"binary").unwrap();

    let mut profile = CommandProfile::new("prof-1", "Linter", &bin_path, "sha");
    profile.allowed_args_template = vec![
        "--check".to_string(),
        "--format".to_string(),
        "$FILE".to_string(),
    ];

    // Valid arguments matching template exactly
    assert!(
        profile
            .validate_arguments(&["--check", "--format", "src/main.rs"])
            .is_ok()
    );

    // Injection attempt: flag injection in value placeholder
    let err_flag = profile
        .validate_arguments(&["--check", "--format", "--evil-flag"])
        .unwrap_err();
    assert!(matches!(err_flag, ProfileError::InvalidArguments(_)));

    // Mismatched fixed argument
    let err_arg = profile
        .validate_arguments(&["--fix", "--format", "src/main.rs"])
        .unwrap_err();
    assert!(matches!(err_arg, ProfileError::InvalidArguments(_)));

    // Excess arguments
    let err_excess = profile
        .validate_arguments(&["--check", "--format", "src/main.rs", "--extra"])
        .unwrap_err();
    assert!(matches!(err_excess, ProfileError::InvalidArguments(_)));
}

#[test]
fn test_environment_scrubbing() {
    let tmp = TempDir::new().unwrap();
    let bin_path = tmp.path().join("tool.exe");
    fs::write(&bin_path, b"binary").unwrap();

    // Set sensitive ambient environment variables
    unsafe {
        std::env::set_var("AWS_SECRET_ACCESS_KEY", "super-secret-aws-key");
        std::env::set_var("SSH_AUTH_SOCK", "/tmp/ssh.sock");
        std::env::set_var("LD_PRELOAD", "/evil/inject.so");
        std::env::set_var("ALLOWED_SAFE_CONFIG", "safe-value-123");
    }

    let mut profile = CommandProfile::new("prof-env", "Tool", &bin_path, "sha");
    profile.allowed_env_vars = vec![
        "ALLOWED_SAFE_CONFIG".to_string(),
        "AWS_SECRET_ACCESS_KEY".to_string(), // Even if mistakenly requested, must be blocked
        "LD_PRELOAD".to_string(),            // Loader variable, must be blocked
    ];

    let sanitized = profile.build_sanitized_env();

    // Sensitive ambient variables must be completely scrubbed
    assert!(!sanitized.contains_key("AWS_SECRET_ACCESS_KEY"));
    assert!(!sanitized.contains_key("SSH_AUTH_SOCK"));
    assert!(!sanitized.contains_key("LD_PRELOAD"));

    // Explicitly allowed safe config is preserved
    assert_eq!(
        sanitized.get("ALLOWED_SAFE_CONFIG").map(|s| s.as_str()),
        Some("safe-value-123")
    );
}
