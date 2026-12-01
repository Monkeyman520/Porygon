#![allow(unused)]
use control_ui::views::approvals::{ApprovalSubmissionRequest, ApprovalVisualizer};
use control_ui::views::diff_viewer::DiffViewer;
use domain::ChangeType;
use publisher::{ApprovalError, CanonicalReviewArtifact, CanonicalReviewItem};
use std::path::PathBuf;

#[test]
fn test_anti_confusion_and_homoglyph_rendering_acceptance() {
    // Acceptance criterion 1:
    // Filenames with homoglyphs or bidirectional text overrides are rendered with visible hex escapes or visual alert badges.

    // Cyrillic Small Letter A ('а' = U+0430) mixed with Latin in filename
    let homoglyph_item = CanonicalReviewItem {
        original_path: PathBuf::from("src/\u{0430}uth.rs"),
        original_path_escaped: "src/\\u{0430}uth.rs".to_string(),
        resolved_path: PathBuf::from("src/\u{0430}uth.rs"),
        change_type: ChangeType::Replace,
        before_hash: Some("h1".to_string()),
        after_hash: Some("h2".to_string()),
        patch_hash: None,
        before_size: Some(10),
        after_size: Some(20),
        is_binary: false,
        is_symlink: false,
        symlink_target: None,
        mode: Some(0o644),
        format_decision_source: None,
        is_truncated: false,
    };

    let rendered_homoglyph = DiffViewer::render_item(&homoglyph_item, None);
    assert!(rendered_homoglyph.has_confusables);
    assert!(
        rendered_homoglyph
            .display_path
            .contains("[CONFUSABLE:cyrillic:a:U+0430]")
    );
    assert!(
        rendered_homoglyph
            .warning_badge
            .as_ref()
            .unwrap()
            .contains("HOMOGLYPH CONFUSABLE CHARACTERS DETECTED")
    );

    // Bidirectional text override ('\u{202E}' Right-to-Left Override)
    let bidi_item = CanonicalReviewItem {
        original_path: PathBuf::from("report\u{202E}txt.exe"),
        original_path_escaped: "report\\u{202e}txt.exe".to_string(),
        resolved_path: PathBuf::from("report\u{202E}txt.exe"),
        change_type: ChangeType::Create,
        before_hash: None,
        after_hash: Some("h3".to_string()),
        patch_hash: None,
        before_size: None,
        after_size: Some(50),
        is_binary: false,
        is_symlink: false,
        symlink_target: None,
        mode: Some(0o644),
        format_decision_source: None,
        is_truncated: false,
    };

    let rendered_bidi = DiffViewer::render_item(&bidi_item, None);
    assert!(rendered_bidi.has_bidi_overrides);
    assert!(rendered_bidi.display_path.contains("[U+202E]"));
    assert!(
        rendered_bidi
            .warning_badge
            .as_ref()
            .unwrap()
            .contains("BIDIRECTIONAL TEXT OVERRIDE DETECTED")
    );
}

#[test]
fn test_exceptional_consent_enforcement_acceptance() {
    // Acceptance criterion 2 / Spec §18:
    // Attempting to approve a batch with truncated diffs or binary content without checking
    // the exceptional acknowledgement checkbox fails validation.

    let normal_item = CanonicalReviewItem {
        original_path: PathBuf::from("src/lib.rs"),
        original_path_escaped: "src/lib.rs".to_string(),
        resolved_path: PathBuf::from("src/lib.rs"),
        change_type: ChangeType::Replace,
        before_hash: Some("a1".to_string()),
        after_hash: Some("a2".to_string()),
        patch_hash: None,
        before_size: Some(100),
        after_size: Some(150),
        is_binary: false,
        is_symlink: false,
        symlink_target: None,
        mode: Some(0o644),
        format_decision_source: None,
        is_truncated: false,
    };

    let truncated_item = CanonicalReviewItem {
        original_path: PathBuf::from("src/giant_generated.rs"),
        original_path_escaped: "src/giant_generated.rs".to_string(),
        resolved_path: PathBuf::from("src/giant_generated.rs"),
        change_type: ChangeType::Replace,
        before_hash: Some("b1".to_string()),
        after_hash: Some("b2".to_string()),
        patch_hash: None,
        before_size: Some(500_000),
        after_size: Some(1_000_000),
        is_binary: false,
        is_symlink: false,
        symlink_target: None,
        mode: Some(0o644),
        format_decision_source: None,
        is_truncated: true, // Truncated diff!
    };

    let binary_item = CanonicalReviewItem {
        original_path: PathBuf::from("assets/image.png"),
        original_path_escaped: "assets/image.png".to_string(),
        resolved_path: PathBuf::from("assets/image.png"),
        change_type: ChangeType::Create,
        before_hash: None,
        after_hash: Some("c1".to_string()),
        patch_hash: None,
        before_size: None,
        after_size: Some(50_000),
        is_binary: true, // Binary content!
        is_symlink: false,
        symlink_target: None,
        mode: Some(0o644),
        format_decision_source: None,
        is_truncated: false,
    };

    // Case 1: Batch with normal untruncated items
    let clean_artifact = CanonicalReviewArtifact::new(
        "batch-clean",
        "proj-1",
        "ws-1",
        1,
        vec![normal_item.clone()],
    );
    let clean_view = ApprovalVisualizer::prepare_view(&clean_artifact, "manifest-clean", 3600);
    assert!(!clean_view.has_truncated_or_binary_content);

    let clean_sub = ApprovalSubmissionRequest {
        batch_id: "batch-clean".to_string(),
        project_id: "proj-1".to_string(),
        canonical_artifact_digest: clean_view.canonical_artifact_digest.clone(),
        manifest_digest: "manifest-clean".to_string(),
        explicit_truncation_acknowledged: false,
        user_presence_confirmed: true,
    };

    // Clean approval succeeds without truncation checkbox
    let res_clean = ApprovalVisualizer::process_approval("security-admin", &clean_view, &clean_sub);
    assert!(res_clean.is_ok());

    // Case 2: Batch with TRUNCATED item
    let truncated_artifact = CanonicalReviewArtifact::new(
        "batch-truncated",
        "proj-1",
        "ws-1",
        1,
        vec![normal_item.clone(), truncated_item],
    );
    let trunc_view = ApprovalVisualizer::prepare_view(&truncated_artifact, "manifest-trunc", 3600);
    assert!(trunc_view.has_truncated_or_binary_content);

    let trunc_sub_no_ack = ApprovalSubmissionRequest {
        batch_id: "batch-truncated".to_string(),
        project_id: "proj-1".to_string(),
        canonical_artifact_digest: trunc_view.canonical_artifact_digest.clone(),
        manifest_digest: "manifest-trunc".to_string(),
        explicit_truncation_acknowledged: false, // Checkbox unchecked!
        user_presence_confirmed: true,
    };

    // Must FAIL validation according to Spec §18
    let err_trunc =
        ApprovalVisualizer::process_approval("security-admin", &trunc_view, &trunc_sub_no_ack);
    assert!(matches!(
        err_trunc,
        Err(ApprovalError::TruncatedUndisplayedContent)
    ));

    // With explicit acknowledgement checkbox checked -> Succeeds
    let trunc_sub_with_ack = ApprovalSubmissionRequest {
        explicit_truncation_acknowledged: true, // User checked the box
        ..trunc_sub_no_ack
    };
    let ok_trunc =
        ApprovalVisualizer::process_approval("security-admin", &trunc_view, &trunc_sub_with_ack);
    assert!(ok_trunc.is_ok());

    // Case 3: Batch with BINARY item
    let binary_artifact = CanonicalReviewArtifact::new(
        "batch-binary",
        "proj-1",
        "ws-1",
        1,
        vec![normal_item, binary_item],
    );
    let bin_view = ApprovalVisualizer::prepare_view(&binary_artifact, "manifest-bin", 3600);
    assert!(bin_view.has_truncated_or_binary_content);

    let bin_sub_no_ack = ApprovalSubmissionRequest {
        batch_id: "batch-binary".to_string(),
        project_id: "proj-1".to_string(),
        canonical_artifact_digest: bin_view.canonical_artifact_digest.clone(),
        manifest_digest: "manifest-bin".to_string(),
        explicit_truncation_acknowledged: false,
        user_presence_confirmed: true,
    };

    // Must FAIL validation
    let err_bin =
        ApprovalVisualizer::process_approval("security-admin", &bin_view, &bin_sub_no_ack);
    assert!(matches!(
        err_bin,
        Err(ApprovalError::TruncatedUndisplayedContent)
    ));

    // With explicit acknowledgement -> Succeeds
    let bin_sub_with_ack = ApprovalSubmissionRequest {
        explicit_truncation_acknowledged: true,
        ..bin_sub_no_ack
    };
    let ok_bin =
        ApprovalVisualizer::process_approval("security-admin", &bin_view, &bin_sub_with_ack);
    assert!(ok_bin.is_ok());
}
