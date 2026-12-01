//! Cross-product adversarial Git + path fixtures used by publisher/confine write paths.
//! Ensures publish recovery and materialization cannot be steered by crafted relative paths.

use platform_fs::{ConfinementError, resolve_confined_path};
use std::fs;
use std::path::Path;
use tempfile::TempDir;

/// Simulates a malicious publish journal relative_path value.
#[test]
fn malicious_journal_relative_paths_cannot_escape_workspace() {
    let workspace = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    fs::write(outside.path().join("owned.txt"), b"attacker").unwrap();

    let journal_paths = [
        "../outside_owned",
        "..\\outside_owned",
        "sub/../../outside_owned",
        "/etc/passwd",
        "C:\\Windows\\System32\\evil.dll",
        "sub/./../../outside/owned.txt",
    ];

    for rel in journal_paths {
        let res = resolve_confined_path(workspace.path(), Path::new(rel));
        assert!(
            res.is_err(),
            "journal path {rel:?} must not resolve outside workspace"
        );
    }

    // Legitimate journal path still works
    fs::create_dir_all(workspace.path().join("src")).unwrap();
    fs::write(workspace.path().join("src/lib.rs"), b"fn main(){}").unwrap();
    let ok = resolve_confined_path(workspace.path(), Path::new("src/lib.rs"));
    assert!(ok.is_ok(), "legitimate relative path must resolve: {ok:?}");
}

/// Git worktree materialization paths must reject the same escape set.
#[test]
fn materialize_relative_paths_reject_escape_set() {
    let worktree = TempDir::new().unwrap();
    let escapes = ["../x", "..\\x", "a/../../x", "/tmp/x"];
    for e in escapes {
        assert!(
            matches!(
                resolve_confined_path(worktree.path(), Path::new(e)),
                Err(ConfinementError::PathEscape(_)) | Err(_)
            ),
            "materialize path {e:?} must fail"
        );
    }
}
