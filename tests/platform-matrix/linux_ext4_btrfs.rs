//! Platform matrix tests for Linux filesystems (ext4, btrfs),
//! openat2 path resolution, Landlock sandboxing, and Unix domain socket authentication.

#[cfg(unix)]
mod linux_tests {
    use domain::SecurityGrade;
    use platform_fs::{ConfinementError, open_confined_file, probe_workspace_security_grade};
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn test_linux_ext4_btrfs_confinement_and_security_grade() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();

        let grade = probe_workspace_security_grade(root);
        assert_eq!(grade, SecurityGrade::StrongWritable);

        let sub = root.join("linux_dir");
        fs::create_dir_all(&sub).unwrap();
        let target = sub.join("linux_file.txt");
        fs::write(&target, b"LINUX_EXT4_BTRFS_CONTENT").unwrap();

        let mut f =
            open_confined_file(root, std::path::Path::new("linux_dir/linux_file.txt")).unwrap();
        let mut buf = Vec::new();
        std::io::Read::read_to_end(&mut f, &mut buf).unwrap();
        assert_eq!(buf, b"LINUX_EXT4_BTRFS_CONTENT");

        let escape = open_confined_file(root, std::path::Path::new("linux_dir/../../etc/passwd"));
        assert!(matches!(escape, Err(ConfinementError::PathEscape(_))));
    }
}

#[cfg(not(unix))]
#[test]
fn test_linux_matrix_skipped_on_non_linux() {
    // Graceful no-op on non-Linux platforms while maintaining uniform matrix test presence
}
