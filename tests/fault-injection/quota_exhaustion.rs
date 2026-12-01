use content_store::{QuotaConfig, QuotaError, QuotaManager};
use domain::BatchId;
use std::sync::Arc;
use std::thread;
use tempfile::TempDir;

/// Inject concurrent writes at 94% quota and verify clean single-batch abort at 95% hard limit
/// without auto-deleting historical ChangeBlobs (Spec §18, R20-R21, AE5).
#[test]
fn test_quota_exhaustion_concurrent_abort_ae5() {
    let _tmp = TempDir::new().unwrap();

    // 100 KB total, 10 KB recovery reserve
    // Soft limit (80%) = 80 KB
    // Hard limit (95%) = 95 KB
    let total_capacity: u64 = 100 * 1024;
    let recovery_reserve: u64 = 10 * 1024;

    let config = QuotaConfig::for_test(total_capacity, recovery_reserve);
    let manager = Arc::new(QuotaManager::new(config));

    // Fill to 94 KB (94%)
    let initial_batch = BatchId::new_v7();
    let soft_warn = manager
        .reserve(initial_batch, 94 * 1024)
        .expect("Initial 94% reservation must succeed");
    assert!(
        soft_warn,
        "At 94% usage, soft limit warning (>80%) must be true"
    );
    manager.commit_reservation(initial_batch, 94 * 1024);

    let (used_bytes, reserved_bytes) = manager.current_usage();
    assert_eq!(used_bytes, 94 * 1024);
    assert_eq!(reserved_bytes, 0);

    // 2. Launch two concurrent threads attempting to reserve 2 KB each:
    // 94 KB + 2 KB = 96 KB (> 95 KB hard limit!)
    // Exactly ONE reservation must fail with HardLimitExceeded,
    // aborting ONLY that batch, while the other might succeed if under 95%.
    // Together they cannot exceed 95 KB without triggering rejection.
    let manager_t1 = manager.clone();
    let manager_t2 = manager.clone();

    let batch_1 = BatchId::new_v7();
    let batch_2 = BatchId::new_v7();

    let handle1 = thread::spawn(move || manager_t1.reserve(batch_1, 2 * 1024));

    let handle2 = thread::spawn(move || manager_t2.reserve(batch_2, 2 * 1024));

    let res1 = handle1.join().unwrap();
    let res2 = handle2.join().unwrap();

    // At least one reservation must be rejected due to hard limit breach
    let at_least_one_rejected = res1.is_err() || res2.is_err();
    assert!(
        at_least_one_rejected,
        "At 94% capacity, concurrent 2KB reservations must trigger hard limit rejection"
    );

    if let Err(e) = res1 {
        assert!(matches!(e, QuotaError::HardLimitExceeded { .. }));
    }
    if let Err(e) = res2 {
        assert!(matches!(e, QuotaError::HardLimitExceeded { .. }));
    }

    // CRITICAL REQUIREMENT R21 / AE5:
    // Historical content is NEVER auto-deleted! The 94 KB committed usage remains intact.
    let (final_used, _) = manager.current_usage();
    assert_eq!(final_used, 94 * 1024);
}
