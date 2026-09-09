use domain::ChangeType;
use publisher::{ApprovalError, CanonicalReviewArtifact, CanonicalReviewItem, HumanApprovalRecord};
use std::path::PathBuf;

#[test]
fn test_approval_invalidation_on_artifact_or_policy_mutation() {
    let item1 = CanonicalReviewItem {
        original_path: PathBuf::from("src/main.rs"),
        original_path_escaped: "src/main.rs".to_string(),
        resolved_path: PathBuf::from("src/main.rs"),
        change_type: ChangeType::Replace,
        before_hash: Some("hash1".to_string()),
        after_hash: Some("hash2".to_string()),
        patch_hash: None,
        before_size: Some(10),
        after_size: Some(20),
        is_binary: false,
        is_symlink: false,
        symlink_target: None,
        mode: Some(0o644),
        format_decision_source: Some("editorconfig".to_string()),
        is_truncated: false,
    };

    let artifact1 =
        CanonicalReviewArtifact::new("batch-1", "proj-1", "/root", 1, vec![item1.clone()]);
    let digest1 = artifact1.compute_artifact_digest();

    let approval = HumanApprovalRecord::new(
        "appr-1",
        "batch-1",
        "operator",
        &digest1,
        "manifest-1",
        3600,
        false,
    );

    // Initial validation against exact artifact succeeds
    assert!(approval.validate(&digest1, false).is_ok());

    // 1. Invalidation: modification of file content/hash changes artifact digest
    let mut item2 = item1.clone();
    item2.after_hash = Some("hash2_modified".to_string());
    let artifact2 = CanonicalReviewArtifact::new("batch-1", "proj-1", "/root", 1, vec![item2]);
    let digest2 = artifact2.compute_artifact_digest();

    let err_mod = approval.validate(&digest2, false).unwrap_err();
    assert!(matches!(err_mod, ApprovalError::ArtifactMismatch { .. }));

    // 2. Invalidation: policy change (e.g. format_decision_source changed from editorconfig to gitattributes)
    let mut item3 = item1.clone();
    item3.format_decision_source = Some("gitattributes".to_string());
    let artifact3 = CanonicalReviewArtifact::new("batch-1", "proj-1", "/root", 1, vec![item3]);
    let digest3 = artifact3.compute_artifact_digest();

    let err_pol = approval.validate(&digest3, false).unwrap_err();
    assert!(matches!(err_pol, ApprovalError::ArtifactMismatch { .. }));

    // 3. Material truncation denial: artifact has truncated content without explicit human acknowledgement
    let mut item_trunc = item1.clone();
    item_trunc.is_truncated = true;
    let artifact_trunc =
        CanonicalReviewArtifact::new("batch-1", "proj-1", "/root", 1, vec![item_trunc]);
    let digest_trunc = artifact_trunc.compute_artifact_digest();

    let approval_no_ack = HumanApprovalRecord::new(
        "appr-no-ack",
        "batch-1",
        "operator",
        &digest_trunc,
        "manifest-trunc",
        3600,
        false, // NOT explicitly acknowledged
    );
    let err_trunc = approval_no_ack.validate(&digest_trunc, true).unwrap_err();
    assert!(matches!(
        err_trunc,
        ApprovalError::TruncatedUndisplayedContent
    ));

    // Explicit acknowledgement permits approval of truncated/binary artifacts
    let approval_ack = HumanApprovalRecord::new(
        "appr-ack",
        "batch-1",
        "operator",
        &digest_trunc,
        "manifest-trunc",
        3600,
        true, // Explicitly acknowledged!
    );
    assert!(approval_ack.validate(&digest_trunc, true).is_ok());
}
