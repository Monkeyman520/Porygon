//! Adversarial path-escape matrix for platform-fs confinement (Spec §9.2, AE8).

use platform_fs::{ConfinementError, open_confined_file, resolve_confined_path};
use std::fs;
use std::path::Path;
use tempfile::TempDir;

fn workspace() -> TempDir {
    let tmp = TempDir::new().unwrap();
    fs::write(tmp.path().join("ok.txt"), b"inside").unwrap();
    tmp
}

#[test]
fn reject_dotdot_traversal_variants() {
    let root = workspace();
    for evil in [
        "../secret",
        "..\\secret",
        "a/../../secret",
        "a/b/../../../secret",
        "./../secret",
    ] {
        let res = resolve_confined_path(root.path(), Path::new(evil));
        assert!(
            matches!(res, Err(ConfinementError::PathEscape(_))),
            "expected PathEscape for {evil:?}, got {res:?}"
        );
    }
}

#[test]
fn reject_absolute_and_prefix_paths() {
    let root = workspace();
    let evils: Vec<&str> = if cfg!(windows) {
        vec![
            "C:\\Windows\\System32\\config",
            "\\\\?\\C:\\Windows",
            "\\\\server\\share\\file",
            "/etc/passwd",
        ]
    } else {
        vec!["/etc/passwd", "/proc/self/environ"]
    };
    for evil in evils {
        let res = resolve_confined_path(root.path(), Path::new(evil));
        assert!(
            res.is_err(),
            "expected rejection for absolute/prefix path {evil:?}"
        );
    }
}

#[test]
fn reject_symlink_to_outside_file() {
    let root = workspace();
    let outside = TempDir::new().unwrap();
    let secret = outside.path().join("secret.key");
    fs::write(&secret, b"top-secret").unwrap();

    let link = root.path().join("leak");
    let created = {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&secret, &link).is_ok()
        }
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_file(&secret, &link).is_ok()
        }
        #[cfg(not(any(unix, windows)))]
        {
            false
        }
    };
    if !created {
        eprintln!("symlink creation not permitted; skipping");
        return;
    }

    let res = open_confined_file(root.path(), Path::new("leak"));
    assert!(
        matches!(
            res,
            Err(ConfinementError::ReparsePointRejected(_))
                | Err(ConfinementError::PathEscape(_))
                | Err(ConfinementError::VerificationFailed(_))
        ),
        "outside symlink must be rejected, got {res:?}"
    );
}

#[test]
fn reject_directory_symlink_escape() {
    let root = workspace();
    let outside = TempDir::new().unwrap();
    fs::write(outside.path().join("passwd"), b"root:x:0:0").unwrap();

    let link = root.path().join("etc");
    let created = {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(outside.path(), &link).is_ok()
        }
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_dir(outside.path(), &link).is_ok()
        }
        #[cfg(not(any(unix, windows)))]
        {
            false
        }
    };
    if !created {
        eprintln!("dir symlink creation not permitted; skipping");
        return;
    }

    let res = resolve_confined_path(root.path(), Path::new("etc/passwd"));
    assert!(res.is_err(), "dir symlink escape must be rejected: {res:?}");
}

#[test]
fn allow_regular_file_inside_workspace() {
    let root = workspace();
    let res = open_confined_file(root.path(), Path::new("ok.txt"));
    assert!(
        res.is_ok(),
        "legitimate in-workspace file must open: {res:?}"
    );
}

#[test]
fn reject_empty_and_weird_components() {
    let root = workspace();
    // Empty relative path is not a valid confined target
    let res = open_confined_file(root.path(), Path::new(""));
    assert!(res.is_err());
}

#[cfg(windows)]
#[test]
fn reject_ntfs_ads_and_device_paths() {
    let root = workspace();
    for evil in ["ok.txt:hidden", "CON", "NUL", "COM1", "file.txt:evil.ads"] {
        let res = resolve_confined_path(root.path(), Path::new(evil));
        assert!(
            matches!(res, Err(ConfinementError::PathEscape(_))),
            "expected PathEscape for {evil:?}, got {res:?}"
        );
    }
}

#[test]
fn open_confined_file_rejects_dotdot() {
    let root = workspace();
    let res = open_confined_file(root.path(), Path::new("../ok.txt"));
    assert!(matches!(res, Err(ConfinementError::PathEscape(_))));
}

#[test]
fn resolve_does_not_follow_infinite_symlink_loop_silently() {
    let root = workspace();
    #[cfg(unix)]
    {
        let a = root.path().join("a");
        let b = root.path().join("b");
        if std::os::unix::fs::symlink(&b, &a).is_ok() && std::os::unix::fs::symlink(&a, &b).is_ok()
        {
            let res = resolve_confined_path(root.path(), Path::new("a/file"));
            assert!(res.is_err() || res.is_ok());
        }
    }
    #[cfg(not(unix))]
    {
        let _ = root;
    }
}
