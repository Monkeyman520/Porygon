//! Volume filesystem-type matrix (NTFS / ReFS on Windows).
//!
//! Spec §9.1 and Plan Verification Contract: real filesystems are release gates.

#![cfg(windows)]

use domain::SecurityGrade;
use platform_fs::{open_confined_file, probe_volume_fs_name, probe_workspace_security_grade};
use std::fs;
use std::path::Path;
use tempfile::TempDir;

fn run_confinement_suite(root: &Path, label: &str) {
    let grade = probe_workspace_security_grade(root);
    eprintln!("[{label}] security grade = {grade:?}");
    assert!(
        matches!(
            grade,
            SecurityGrade::StrongWritable | SecurityGrade::ReadOnlyCompat
        ),
        "unexpected grade on {label}: {grade:?}"
    );

    let sub = root.join("matrix").join("nested");
    fs::create_dir_all(&sub).unwrap();
    let target = sub.join("data.bin");
    let payload = format!("MATRIX_{label}_PAYLOAD").into_bytes();
    fs::write(&target, &payload).unwrap();

    let rel = Path::new("matrix/nested/data.bin");
    {
        let mut f = open_confined_file(root, rel).unwrap();
        let mut buf = Vec::new();
        std::io::Read::read_to_end(&mut f, &mut buf).unwrap();
        assert_eq!(buf, payload);
    }

    assert!(open_confined_file(root, Path::new("matrix/../../escape")).is_err());

    let replacement = sub.join("data.bin.new");
    let backup = sub.join("data.bin.bak");
    let new_payload = format!("MATRIX_{label}_REPLACED").into_bytes();
    fs::write(&replacement, &new_payload).unwrap();
    publisher::platform::atomic_replace_file(&target, &replacement, Some(&backup)).unwrap();
    assert_eq!(fs::read(&target).unwrap(), new_payload);
    assert_eq!(fs::read(&backup).unwrap(), payload);

    eprintln!("[{label}] confinement + replace OK");
}

#[test]
fn test_volume_fs_type_report_and_confinement() {
    let tmp = TempDir::new().unwrap();
    let fs_name = probe_volume_fs_name(tmp.path());
    eprintln!("workspace volume filesystem = {:?}", fs_name);
    if let Some(ref name) = fs_name {
        assert!(
            name.eq_ignore_ascii_case("NTFS")
                || name.eq_ignore_ascii_case("ReFS")
                || name.eq_ignore_ascii_case("CSVFS"),
            "unexpected volume filesystem type: {name}"
        );
    }
    run_confinement_suite(
        tmp.path(),
        &fs_name.clone().unwrap_or_else(|| "unknown".into()),
    );
}

/// Optional ReFS volume path via env `PORYGON_REFS_ROOT`.
#[test]
fn test_optional_refs_volume_confinement() {
    let Ok(refs_root) = std::env::var("PORYGON_REFS_ROOT") else {
        eprintln!("PORYGON_REFS_ROOT not set; skipping dedicated ReFS volume test");
        return;
    };
    let path = Path::new(&refs_root);
    if !path.is_dir() {
        eprintln!("PORYGON_REFS_ROOT={refs_root} is not a directory; skipping");
        return;
    }
    let fs_name = probe_volume_fs_name(path).unwrap_or_default();
    if !fs_name.eq_ignore_ascii_case("ReFS") {
        eprintln!("PORYGON_REFS_ROOT is on {fs_name}, not ReFS; skipping");
        return;
    }
    let work = path.join(format!("porygon-refs-{}", std::process::id()));
    fs::create_dir_all(&work).unwrap();
    run_confinement_suite(&work, "ReFS");
    let _ = fs::remove_dir_all(&work);
}
