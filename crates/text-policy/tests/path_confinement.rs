use std::path::Path;
use tempfile::TempDir;
use text_policy::{EditorConfigError, TextPolicyEngine};

#[test]
fn test_relative_path_traversal_rejection() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let engine = TextPolicyEngine::new(root);

    // Path attempting parent escape `../outside.txt` must be rejected
    let res = engine.resolve(Path::new("../outside.txt"), b"test", None);
    assert!(res.is_err());
    match res.unwrap_err() {
        text_policy::PolicyResolutionError::EditorConfig(EditorConfigError::Parse(msg)) => {
            assert!(
                msg.contains("Path traverses outside workspace root"),
                "Got: {}",
                msg
            );
        }
        other => panic!(
            "Expected EditorConfig parse confinement error, got {:?}",
            other
        ),
    }

    // Path with nested `../../etc/passwd`
    let res2 = engine.resolve(Path::new("sub/../../escape.txt"), b"test", None);
    assert!(res2.is_err());
}
