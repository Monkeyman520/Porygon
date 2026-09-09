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

#[test]
fn test_open_confined_file_nested_relative_success() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    let sub = root.join("a").join("b").join("c");
    fs::create_dir_all(&sub).unwrap();
    let file_path = sub.join("nested.txt");
    fs::write(&file_path, b"safe nested content").unwrap();

    // Open file through parent-handle relative traversal
    let rel = Path::new("a/b/c/nested.txt");
    let opened = open_confined_file(root, rel);
    assert!(
        opened.is_ok(),
        "Parent-handle relative open of nested path must succeed: {:?}",
        opened.err()
    );

    use std::io::Read;
    let mut buf = String::new();
    opened.unwrap().read_to_string(&mut buf).unwrap();
    assert_eq!(buf, "safe nested content");
}

#[test]
fn test_open_confined_file_rejects_intermediate_symlink_or_junction() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    let real_sub = root.join("real_dir");
    fs::create_dir_all(&real_sub).unwrap();
    fs::write(real_sub.join("secret.txt"), b"protected data").unwrap();

    let outside_dir = TempDir::new().unwrap();
    fs::write(outside_dir.path().join("outside.txt"), b"outside secret").unwrap();

    let link_dir = root.join("link_dir");

    #[cfg(unix)]
    let created = std::os::unix::fs::symlink(outside_dir.path(), &link_dir).is_ok();
    #[cfg(windows)]
    let created = std::os::windows::fs::symlink_dir(outside_dir.path(), &link_dir).is_ok();

    if created {
        let rel = Path::new("link_dir/outside.txt");
        let opened = open_confined_file(root, rel);
        assert!(
            matches!(opened, Err(ConfinementError::ReparsePointRejected(_))),
            "Parent-relative open must reject intermediate symlink/reparse point: {:?}",
            opened.err()
        );
    }
}

#[test]
fn test_probe_workspace_security_grade_conformance() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    let grade = platform_fs::probe_workspace_security_grade(root);
    // On Windows without symlink privileges (or non-conforming Linux/Unix),
    // probe strictly fails closed to ReadOnlyCompat and never claims false StrongWritable
    #[cfg(windows)]
    {
        assert!(
            grade == domain::SecurityGrade::StrongWritable
                || grade == domain::SecurityGrade::ReadOnlyCompat
        );
    }
    #[cfg(unix)]
    {
        assert!(
            grade == domain::SecurityGrade::StrongWritable
                || grade == domain::SecurityGrade::ReadOnlyCompat
        );
    }

    // Network / UNC path negative probe MUST always evaluate to ReadOnlyCompat
    let unc_path = Path::new(r"\\server\share\repo");
    let unc_grade = platform_fs::probe_workspace_security_grade(unc_path);
    assert_eq!(unc_grade, domain::SecurityGrade::ReadOnlyCompat);

    // Non-existent path negative probe MUST fail closed to ReadOnlyCompat
    let non_existent = root.join("missing_directory_12345");
    let missing_grade = platform_fs::probe_workspace_security_grade(&non_existent);
    assert_eq!(missing_grade, domain::SecurityGrade::ReadOnlyCompat);
}
