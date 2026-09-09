use std::fs;
use std::path::Path;
use tempfile::TempDir;
use text_policy::{
    ConflictValidationError, EolDecisionSource, PolicyValidator, TargetEol, TextPolicyEngine,
};

#[test]
fn test_editorconfig_precedence_over_git_eol() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    // 1. Setup .editorconfig with end_of_line = crlf
    let ec_content = "[*]\nend_of_line = crlf\ninsert_final_newline = true\n";
    fs::write(root.join(".editorconfig"), ec_content).unwrap();

    let engine = TextPolicyEngine::new(root);

    // Resolve for a newly written file
    let new_content = b"hello world\nline 2";
    let decision = engine
        .resolve(Path::new("src/main.rs"), new_content, None)
        .unwrap();

    assert_eq!(decision.target_eol, Some(TargetEol::Crlf));
    assert_eq!(decision.eol_source, EolDecisionSource::EditorConfig);
    assert_eq!(decision.insert_final_newline, Some(true));

    let formatted = engine.apply_format(&decision, new_content, true).unwrap();
    assert_eq!(formatted, b"hello world\r\nline 2\r\n");
}

#[test]
fn test_explicit_conflict_detection_blocks_sealing() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    // Init a dummy git repo so check-attr works
    let runner = git_engine::ConstrainedGitRunner::default();
    runner.run_git(root, &["init"]).unwrap();

    // .editorconfig specifies lf
    fs::write(root.join(".editorconfig"), "[*]\nend_of_line = lf\n").unwrap();

    // .gitattributes specifies crlf
    fs::write(root.join(".gitattributes"), "* eol=crlf\n").unwrap();

    let validator = PolicyValidator::new(root);

    // Validating path should fail with ExplicitEolConflict
    let err = validator.validate_path(Path::new("file.txt")).unwrap_err();
    match err {
        ConflictValidationError::ExplicitEolConflict {
            path,
            ec_eol,
            git_eol,
        } => {
            assert_eq!(path, Path::new("file.txt"));
            assert_eq!(ec_eol, "lf");
            assert_eq!(git_eol, "crlf");
        }
        other => panic!("Expected ExplicitEolConflict, got {:?}", other),
    }

    // Manifest validation also fails
    let paths = [Path::new("file.txt")];
    assert!(validator.validate_manifest(paths).is_err());
}

#[test]
fn test_mixed_eol_handling_and_preservation() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let engine = TextPolicyEngine::new(root);

    let mixed_bytes = b"line 1\r\nline 2\nline 3\r\n";

    // When there is no EditorConfig, existing file keeps predominant EOL
    let decision = engine
        .resolve(Path::new("mixed.txt"), mixed_bytes, Some(mixed_bytes))
        .unwrap();
    assert_eq!(decision.eol_source, EolDecisionSource::PreservedExisting);

    // Whole file replacement of mixed EOL without explicit decision fails
    let err = engine
        .apply_format(&decision, mixed_bytes, true)
        .unwrap_err();
    assert!(matches!(
        err,
        text_policy::PolicyResolutionError::MixedEolRequiresExplicitNormalization
    ));

    // Non-whole file (e.g. partial patch) preserves untouched mixed content
    let untouched = engine.apply_format(&decision, mixed_bytes, false).unwrap();
    assert_eq!(untouched, mixed_bytes);
}

#[test]
fn test_charset_round_trip_verification() {
    // Valid UTF-8 round-trip
    let valid_bytes = "Héllo wörld".as_bytes();
    let res = text_policy::verify_and_encode_charset(valid_bytes, "utf-8");
    assert!(res.is_ok());

    // Valid ISO-8859-1 (Latin1) round-trip
    let res_latin1 = text_policy::verify_and_encode_charset(b"Hello world", "iso-8859-1");
    assert!(res_latin1.is_ok());
}

#[test]
fn test_apply_format_with_non_utf8_charset() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    // Setup .editorconfig specifying charset = latin1 and end_of_line = crlf
    std::fs::write(
        root.join(".editorconfig"),
        "[*]\ncharset = latin1\nend_of_line = crlf\n",
    )
    .unwrap();

    let engine = TextPolicyEngine::new(root);

    // Create Latin1 bytes with accented characters (0xE9 is 'é' in Latin1)
    let latin1_input: Vec<u8> = vec![b'c', b'a', b'f', 0xE9, b'\n', b'b', b'a', b'r'];

    let decision = engine
        .resolve(Path::new("test.txt"), &latin1_input, None)
        .unwrap();
    assert_eq!(decision.charset.as_deref(), Some("latin1"));
    assert_eq!(decision.target_eol, Some(TargetEol::Crlf));

    // Apply format: should decode from Latin1, normalize LF to CRLF, and re-encode to Latin1 without corruption
    let formatted = engine.apply_format(&decision, &latin1_input, true).unwrap();
    let expected_latin1: Vec<u8> = vec![b'c', b'a', b'f', 0xE9, b'\r', b'\n', b'b', b'a', b'r'];
    assert_eq!(formatted, expected_latin1);
}

#[test]
fn test_editorconfig_clamped_at_workspace_root() {
    let parent_tmp = TempDir::new().unwrap();
    let parent_root = parent_tmp.path();

    // Outside root .editorconfig sets end_of_line = crlf
    std::fs::write(
        parent_root.join(".editorconfig"),
        "[*]\nend_of_line = crlf\n",
    )
    .unwrap();

    // Workspace root is a child directory with NO .editorconfig
    let workspace_root = parent_root.join("workspace");
    std::fs::create_dir_all(&workspace_root).unwrap();

    let engine = TextPolicyEngine::new(&workspace_root);

    // Resolve for a file inside workspace: outside .editorconfig MUST NOT apply!
    let decision = engine
        .resolve(Path::new("src/main.rs"), b"hello\nworld", None)
        .unwrap();

    // Should fallback to default new text (LF), NOT the parent's CRLF
    assert_eq!(decision.target_eol, Some(TargetEol::Lf));
    assert_eq!(decision.eol_source, EolDecisionSource::DefaultNewText);
}

#[test]
fn test_git_attributes_dash_text_receives_no_normalization() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    let runner = git_engine::ConstrainedGitRunner::default();
    runner.run_git(root, &["init"]).unwrap();

    // .gitattributes specifies -text for *.dat
    std::fs::write(root.join(".gitattributes"), "*.dat -text\n").unwrap();

    let engine = TextPolicyEngine::new(root);

    let raw_bytes = b"header\r\npayload\nfooter\r\n";
    let decision = engine
        .resolve(Path::new("data.dat"), raw_bytes, None)
        .unwrap();

    assert!(decision.is_binary);
    assert_eq!(decision.eol_source, EolDecisionSource::BinaryOrNoText);
    assert_eq!(decision.target_eol, None);

    // Applying format must leave bytes verbatim
    let formatted = engine.apply_format(&decision, raw_bytes, true).unwrap();
    assert_eq!(formatted, raw_bytes);
}
