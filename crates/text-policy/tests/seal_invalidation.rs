use std::fs;
use std::path::Path;
use tempfile::TempDir;
use text_policy::{EolDecisionSource, TargetEol, TextPolicyEngine};

#[test]
fn test_in_batch_config_mutation_recomputes_decisions() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    // 1. Initial .editorconfig specifies end_of_line = lf
    fs::write(root.join(".editorconfig"), "[*]\nend_of_line = lf\n").unwrap();

    let engine1 = TextPolicyEngine::new(root);
    let dec1 = engine1
        .resolve(Path::new("src/lib.rs"), b"line1\nline2", None)
        .unwrap();
    assert_eq!(dec1.target_eol, Some(TargetEol::Lf));
    assert_eq!(dec1.eol_source, EolDecisionSource::EditorConfig);

    // 2. Modify .editorconfig inside the batch to crlf
    fs::write(root.join(".editorconfig"), "[*]\nend_of_line = crlf\n").unwrap();

    // 3. Re-evaluate policy across affected files at seal
    let engine2 = TextPolicyEngine::new(root);
    let dec2 = engine2
        .resolve(Path::new("src/lib.rs"), b"line1\nline2", None)
        .unwrap();

    // The new decision reflects the updated .editorconfig!
    assert_eq!(dec2.target_eol, Some(TargetEol::Crlf));
    assert_eq!(dec2.eol_source, EolDecisionSource::EditorConfig);
    assert_ne!(dec1.target_eol, dec2.target_eol);
}

#[test]
fn test_root_true_stops_upward_traversal() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    // Workspace root has .editorconfig setting crlf
    fs::write(root.join(".editorconfig"), "[*]\nend_of_line = crlf\n").unwrap();

    // Subdirectory has .editorconfig with root = true and end_of_line = lf
    let sub = root.join("packages/sub");
    fs::create_dir_all(&sub).unwrap();
    fs::write(
        sub.join(".editorconfig"),
        "root = true\n[*]\nend_of_line = lf\n",
    )
    .unwrap();

    let engine = TextPolicyEngine::new(root);

    let dec = engine
        .resolve(Path::new("packages/sub/file.rs"), b"hello\nworld", None)
        .unwrap();

    // Must be LF because root = true stopped traversal at sub
    assert_eq!(dec.target_eol, Some(TargetEol::Lf));
}
