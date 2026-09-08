use platform_fs::{ConfinementError, open_confined_file, resolve_confined_path};
use std::fs;
use std::path::Path;
use tempfile::TempDir;

#[test]
fn test_rejects_parent_traversal() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    let malicious = Path::new("../outside.txt");
    let res = resolve_confined_path(root, malicious);

    assert!(matches!(res, Err(ConfinementError::PathEscape(_))));
}

#[test]
fn test_rejects_absolute_path() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    let malicious = if cfg!(windows) {
        Path::new("C:\\Windows\\System32")
    } else {
        Path::new("/etc/passwd")
    };
    let res = resolve_confined_path(root, malicious);

    assert!(matches!(res, Err(ConfinementError::PathEscape(_))));
}

#[test]
fn test_rejects_symlink_pointing_outside() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    let outside_tmp = TempDir::new().unwrap();
    let outside_secret = outside_tmp.path().join("secret.key");
    fs::write(&outside_secret, b"sensitive-data").unwrap();

    let inside_link = root.join("link_to_secret");

    #[cfg(unix)]
    let created = std::os::unix::fs::symlink(&outside_secret, &inside_link).is_ok();
    #[cfg(windows)]
    let created = std::os::windows::fs::symlink_file(&outside_secret, &inside_link).is_ok();

    if created {
        let res = open_confined_file(root, Path::new("link_to_secret"));
        assert!(matches!(
            res,
            Err(ConfinementError::ReparsePointRejected(_))
        ));
    }
}

#[test]
fn test_rejects_intermediate_directory_symlink_escape() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    let outside_dir = TempDir::new().unwrap();
    fs::write(outside_dir.path().join("target.txt"), b"outside content").unwrap();

    let intermediate_link = root.join("sub_link");

    #[cfg(unix)]
    let created = std::os::unix::fs::symlink(outside_dir.path(), &intermediate_link).is_ok();
    #[cfg(windows)]
    let created = std::os::windows::fs::symlink_dir(outside_dir.path(), &intermediate_link).is_ok();

    if created {
        // Attempt to access target.txt through intermediate directory symlink
        let res = resolve_confined_path(root, Path::new("sub_link/target.txt"));
        assert!(matches!(
            res,
            Err(ConfinementError::ReparsePointRejected(_))
        ));
    }
}
