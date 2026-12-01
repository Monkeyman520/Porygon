#![allow(unused)]
use daemon::ipc::framing::{FramingError, read_frame, validate_json_depth};
use std::io::Cursor;

#[test]
fn test_pre_allocation_bounding_rejects_oversized_frames() {
    let max_allowed = 1024; // 1 KiB limit

    // Frame claiming 1 MiB length
    let oversized_len: u32 = 1024 * 1024;
    let mut data = Vec::new();
    data.extend_from_slice(&oversized_len.to_be_bytes());
    data.extend_from_slice(&[0u8; 100]); // Partial stream

    let mut cursor = Cursor::new(data);
    let err = read_frame(&mut cursor, max_allowed).unwrap_err();

    // Must be rejected with FrameTooLarge before allocating 1 MiB buffer
    match err {
        FramingError::FrameTooLarge(len, limit) => {
            assert_eq!(len, 1024 * 1024);
            assert_eq!(limit, 1024);
        }
        other => panic!("Expected FrameTooLarge, got {:?}", other),
    }
}

#[test]
fn test_dos_mitigation_deeply_nested_json_rejection() {
    let max_depth = 8;

    // Construct JSON nested 12 levels deep
    let mut deeply_nested = String::new();
    for _ in 0..12 {
        deeply_nested.push_str("{\"a\":");
    }
    deeply_nested.push('1');
    for _ in 0..12 {
        deeply_nested.push('}');
    }

    let err = validate_json_depth(deeply_nested.as_bytes(), max_depth).unwrap_err();
    match err {
        FramingError::MaxDepthExceeded(depth, limit) => {
            assert_eq!(limit, 8);
            assert!(depth > 8);
        }
        other => panic!("Expected MaxDepthExceeded, got {:?}", other),
    }

    // Normal JSON passes
    let normal_json = b"{\"method\": \"read_file\", \"params\": {\"path\": \"src/main.rs\"}}";
    assert!(validate_json_depth(normal_json, max_depth).is_ok());
}
