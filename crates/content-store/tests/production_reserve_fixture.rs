use content_store::{BlobStore, QuotaConfig, QuotaManager};
use std::fs;
use std::sync::Arc;
use tempfile::TempDir;

#[test]
#[ignore = "requires explicit opt-in via cargo test -- --ignored due to 2 GiB physical allocation requirement"]
fn test_default_production_2gib_physical_allocation_on_non_tmpfs() {
    let parent_dir = std::env::var("PHYSICAL_RESERVE_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::env::current_dir().unwrap().join("target"));

    fs::create_dir_all(&parent_dir).unwrap();
    let temp_sub = TempDir::new_in(&parent_dir)
        .expect("Failed to create temporary directory for reserve test");

    let default_config = QuotaConfig::default();
    let quota = Arc::new(QuotaManager::new(default_config));

    let _store =
        BlobStore::new(temp_sub.path(), quota).expect("BlobStore init with 2GiB reserve failed");

    let reserve_file = temp_sub.path().join("recovery_reserve.bin");
    assert!(reserve_file.exists());

    let meta = fs::metadata(&reserve_file).expect("Failed to read reserve metadata");
    assert_eq!(meta.len(), 2 * 1024 * 1024 * 1024); // Exactly 2 GiB

    // TempDir drop cleanly deletes only the inner test directory and reserve file
}
