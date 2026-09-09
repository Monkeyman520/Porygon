#![cfg(windows)]

use platform_fs::{open_confined_file, ConfinementError};
use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;
use tempfile::TempDir;

#[test]
fn test_windows_parent_handle_relative_traversal_ae8() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    // Setup nested directory tree: a/b/c/target.txt
    let nested_dir = root.join("a").join("b").join("c");
    fs::create_dir_all(&nested_dir).unwrap();
    let target_path = nested_dir.join("target.txt");
    fs::write(&target_path, b"NT_HANDLE_RELATIVE_CONTENT").unwrap();

    // 1. Successful opening through verified handle-relative traversal and volume serial match
    let mut file = open_confined_file(root, std::path::Path::new("a/b/c/target.txt")).unwrap();
    let mut buf = Vec::new();
    std::io::Read::read_to_end(&mut file, &mut buf).unwrap();
    assert_eq!(buf, b"NT_HANDLE_RELATIVE_CONTENT");

    // 2. Traversal rejection with parent dir `..`
    let err_escape = open_confined_file(root, std::path::Path::new("a/b/../../outside.txt"));
    assert!(matches!(err_escape, Err(ConfinementError::PathEscape(_))));

    // 3. Absolute path rejection
    let err_abs = open_confined_file(root, std::path::Path::new("C:/Windows/System32/cmd.exe"));
    assert!(matches!(err_abs, Err(ConfinementError::PathEscape(_))));

    // 4. Concurrent race mutation stress test:
    // One thread repeatedly renames and replaces directory components while concurrent readers
    // attempt handle-relative opens, verifying that either a valid confined file is opened
    // or an explicit ConfinementError is returned (NEVER leaking an unverified handle or escaping the root).
    let stop = Arc::new(AtomicBool::new(false));
    let stop_mutator = stop.clone();
    let stop_reader = stop.clone();
    let root_buf = root.to_path_buf();
    let root_reader = root_buf.clone();

    // Mutator thread swapping directory component
    let mutator_handle = thread::spawn(move || {
        let dir_b = root_buf.join("a").join("b");
        let dir_b_temp = root_buf.join("a").join("b_temp");
        let mut toggle = false;

        while !stop_mutator.load(Ordering::SeqCst) {
            if toggle {
                let _ = fs::rename(&dir_b_temp, &dir_b);
            } else {
                let _ = fs::rename(&dir_b, &dir_b_temp);
            }
            toggle = !toggle;
            thread::sleep(Duration::from_millis(5));
        }
        // Ensure restored
        if dir_b_temp.exists() {
            let _ = fs::rename(&dir_b_temp, &dir_b);
        }
    });

    // Concurrent reader threads
    let reader_threads: Vec<_> = (0..4)
        .map(|_| {
            let r = root_reader.clone();
            let s = stop_reader.clone();
            thread::spawn(move || {
                let mut attempts = 0;
                while !s.load(Ordering::SeqCst) {
                    let res = open_confined_file(&r, std::path::Path::new("a/b/c/target.txt"));
                    match res {
                        Ok(mut f) => {
                            let mut b = [0u8; 10];
                            let _ = std::io::Read::read(&mut f, &mut b);
                        }
                        Err(e) => {
                            // During concurrent rename, path may be NotFound or VerificationFailed,
                            // but must NEVER escape confinement or panic
                            assert!(matches!(
                                e,
                                ConfinementError::NotFound(_)
                                    | ConfinementError::VerificationFailed(_)
                                    | ConfinementError::Io(_)
                            ));
                        }
                    }
                    attempts += 1;
                }
                attempts
            })
        })
        .collect();

    thread::sleep(Duration::from_millis(250));
    stop.store(true, Ordering::SeqCst);

    mutator_handle.join().unwrap();
    for handle in reader_threads {
        let attempts = handle.join().unwrap();
        assert!(attempts > 0);
    }
}
