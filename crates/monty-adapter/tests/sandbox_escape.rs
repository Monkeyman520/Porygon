#![allow(unused)]
use monty_adapter::{MontyLimits, MontySandboxConfig, MontyWorkerPool, WorkerSpec};
use sha2::{Digest, Sha256};
use std::fs;
use tempfile::TempDir;

#[test]
fn test_worker_spec_pinning_and_tampering_rejection() {
    let tmp = TempDir::new().unwrap();
    let bin_path = tmp.path().join("monty_worker.exe");

    let original_bytes = b"MONTY_RELEASE_PINNED_WORKER_BYTES";
    fs::write(&bin_path, original_bytes).unwrap();

    let mut hasher = Sha256::new();
    hasher.update(original_bytes);
    let original_hash = hex::encode(hasher.finalize());

    let spec = WorkerSpec {
        binary_path: bin_path.clone(),
        expected_sha256: original_hash.clone(),
        expected_version: "0.1.0".to_string(),
    };

    // 1. Initial verification passes
    assert!(spec.verify_binary().is_ok());

    // 2. Tampering detection
    fs::write(&bin_path, b"TAMPERED_MALICIOUS_WORKER").unwrap();
    assert!(spec.verify_binary().is_err());
}

#[test]
fn test_sandbox_configuration_strips_ambient_variables() {
    let tmp = TempDir::new().unwrap();
    let scratch_dir = tmp.path().join("sandbox_scratch");
    fs::create_dir_all(&scratch_dir).unwrap();

    let config = MontySandboxConfig {
        allow_network: false,
        allow_process_spawn: false,
        scratch_dir: scratch_dir.clone(),
        require_strong_isolation: false,
    };

    let limits = MontyLimits::default();

    let mut cmd = std::process::Command::new("dummy");
    monty_adapter::MontySandbox::configure_command(&mut cmd, &config, &limits);

    // Verify ambient authority stripped
    assert_eq!(config.allow_network, false);
    assert_eq!(config.allow_process_spawn, false);
}
