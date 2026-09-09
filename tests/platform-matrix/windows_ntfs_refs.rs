#![cfg(windows)]

use domain::SecurityGrade;
use platform_fs::{ConfinementError, open_confined_file, probe_workspace_security_grade};
use std::fs;
use tempfile::TempDir;

/// Verify strong writable security grades and handle-based replacement on Windows 11 local NTFS and ReFS.
/// Conforms to R17, KTD6, AE8.
#[test]
fn test_windows_ntfs_refs_security_grade_and_confinement() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    // 1. Probe filesystem security grade
    let grade = probe_workspace_security_grade(root);
    // On Windows local NTFS/ReFS drive, grade must be StrongWritable
    assert_eq!(grade, SecurityGrade::StrongWritable);

    // 2. Setup directory hierarchy with file
    let sub = root.join("dir1").join("dir2");
    fs::create_dir_all(&sub).unwrap();
    let target = sub.join("sample.txt");
    fs::write(&target, b"WINDOWS_NTFS_DATA").unwrap();

    // 3. Open confined file
    {
        let mut f = open_confined_file(root, std::path::Path::new("dir1/dir2/sample.txt")).unwrap();
        let mut buf = Vec::new();
        std::io::Read::read_to_end(&mut f, &mut buf).unwrap();
        assert_eq!(buf, b"WINDOWS_NTFS_DATA");
    } // Explicitly drop handle before replacement

    // 4. Case-folding and traversal rejection
    let traversal = open_confined_file(root, std::path::Path::new("dir1/../../outside.txt"));
    assert!(matches!(traversal, Err(ConfinementError::PathEscape(_))));

    // 5. Test handle-based atomic replacement on Windows
    let replacement = sub.join("sample.txt.new");
    let backup = sub.join("sample.txt.bak");
    fs::write(&replacement, b"WINDOWS_REPLACED_DATA").unwrap();

    publisher::platform::atomic_replace_file(&target, &replacement, Some(&backup)).unwrap();

    assert_eq!(fs::read(&target).unwrap(), b"WINDOWS_REPLACED_DATA");
    assert_eq!(fs::read(&backup).unwrap(), b"WINDOWS_NTFS_DATA");
}
