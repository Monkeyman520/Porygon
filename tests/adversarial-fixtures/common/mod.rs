//! Shared helpers for adversarial Git/path fixtures (Plan Verification Contract).

use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// Creates a marker path unique to this temp root.
pub fn marker(root: &Path, name: &str) -> PathBuf {
    root.join(name)
}

/// Writes a cross-platform script that creates `marker` if executed.
pub fn write_marker_script(path: &Path, marker_path: &Path) {
    #[cfg(windows)]
    let script = format!("@echo pwned> \"{}\"\r\n", marker_path.display());
    #[cfg(not(windows))]
    let script = format!("#!/bin/sh\nprintf pwned > '{}'\n", marker_path.display());
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    fs::write(path, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o755));
    }
}

/// Asserts that none of the marker files exist (no repository-controlled process ran).
pub fn assert_no_markers(markers: &[&PathBuf]) {
    for m in markers {
        assert!(
            !m.exists(),
            "SECURITY FAILURE: adversarial process executed; marker exists: {}",
            m.display()
        );
    }
}

/// Initializes a git repo at `dir` using the system git binary (setup only).
pub fn init_repo(dir: &Path) {
    let status = std::process::Command::new("git")
        .arg("init")
        .current_dir(dir)
        .status()
        .expect("git init failed");
    assert!(status.success());
}

/// TempDir + initialized git repo.
pub struct AdversarialRepo {
    #[allow(dead_code)]
    pub tmp: TempDir,
    pub root: PathBuf,
}

impl AdversarialRepo {
    pub fn new() -> Self {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().to_path_buf();
        init_repo(&root);
        Self { tmp, root }
    }

    pub fn path(&self) -> &Path {
        &self.root
    }
}
