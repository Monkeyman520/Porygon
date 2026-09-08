use crate::vfs::{BatchVfs, VfsError};
use domain::{BatchId, BatchState};
use state_store::StateStoreWriter;
use std::sync::Arc;

/// Derived batch conflict fork result (Spec §10.1, T0006).
#[derive(Debug, Clone)]
pub struct DerivedBatch {
    pub parent_batch_id: BatchId,
    pub derived_batch_id: BatchId,
    pub baseline_entry_count: usize,
}

/// Conflict resolution and batch derivation manager.
pub struct ConflictManager {
    state_store: Arc<StateStoreWriter>,
}

impl ConflictManager {
    pub fn new(state_store: Arc<StateStoreWriter>) -> Self {
        Self { state_store }
    }

    /// Forks an unresolvable or conflicted batch into a new parented batch:
    /// 1. Marks original parent batch as CONFLICTED.
    /// 2. Creates a new batch in OPEN state retaining the latest resolved file states from parent VFS as its baseline entries.
    pub fn derive_batch(
        &self,
        parent_vfs: &BatchVfs,
        new_base_commit_hash: Option<String>,
    ) -> Result<DerivedBatch, VfsError> {
        let parent_id = parent_vfs.batch_id();
        let derived_id = BatchId::new_v7();

        // 1. Mark parent as CONFLICTED
        self.state_store
            .update_batch_state(parent_id, BatchState::Conflicted)?;

        // 2. Prepare baseline entries from the parent's current VFS file view
        let entries: Vec<(String, String, u64, bool, bool)> = parent_vfs
            .list_files()
            .into_iter()
            .map(|f| {
                (
                    f.relative_path.to_string_lossy().to_string(),
                    f.blob_digest.as_str().to_string(),
                    f.size_bytes,
                    f.is_untracked,
                    f.requires_approval,
                )
            })
            .collect();

        let count = entries.len();

        // 3. Atomically create new batch with baseline in OPEN state
        self.state_store.create_batch_with_baseline(
            derived_id,
            parent_vfs.workspace_id(),
            parent_vfs.project_id(),
            BatchState::Open,
            new_base_commit_hash.or_else(|| parent_vfs.base_commit_hash().map(|s| s.to_string())),
            entries,
        )?;

        // 4. Record audit event linking derivation
        let payload = serde_json::json!({
            "action": "derive_batch",
            "parent_batch_id": parent_id.to_string(),
            "derived_batch_id": derived_id.to_string(),
            "carried_files_count": count,
        });
        self.state_store.append_audit_event(
            None,
            Some(derived_id),
            "BATCH_DERIVED",
            payload.to_string(),
        )?;

        Ok(DerivedBatch {
            parent_batch_id: parent_id,
            derived_batch_id: derived_id,
            baseline_entry_count: count,
        })
    }
}
