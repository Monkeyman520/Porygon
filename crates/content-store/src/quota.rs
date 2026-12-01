use crate::platform_alloc::preallocate_file;
use domain::BatchId;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::path::Path;
use std::sync::Arc;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum QuotaError {
    #[error(
        "Hard quota exceeded: reservation {requested_bytes} bytes exceeds hard limit threshold"
    )]
    HardLimitExceeded {
        requested_bytes: u64,
        available_bytes: u64,
        owning_batch: BatchId,
    },
    #[error("Reservation not found")]
    ReservationNotFound,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuotaConfig {
    pub total_quota_bytes: u64,
    pub soft_limit_percent: u8, // default 80
    pub hard_limit_percent: u8, // default 95
    /// Minimum physical recovery reserve in bytes. Defaults to 2 GiB per Spec §19,
    /// but can be set in test-only configurations to accommodate limited tmpfs filesystems.
    pub min_recovery_reserve_bytes: u64,
}

impl Default for QuotaConfig {
    fn default() -> Self {
        Self {
            total_quota_bytes: 10 * 1024 * 1024 * 1024, // 10 GiB
            soft_limit_percent: 80,
            hard_limit_percent: 95,
            min_recovery_reserve_bytes: 2 * 1024 * 1024 * 1024, // 2 GiB strict production requirement per Spec §19
        }
    }
}

impl QuotaConfig {
    /// Factory for testing environments with limited physical tmpfs/disk capacity.
    pub fn for_test(total_bytes: u64, min_reserve_bytes: u64) -> Self {
        Self {
            total_quota_bytes: total_bytes,
            soft_limit_percent: 80,
            hard_limit_percent: 95,
            min_recovery_reserve_bytes: min_reserve_bytes,
        }
    }
}

pub struct QuotaManager {
    config: QuotaConfig,
    state: Arc<Mutex<QuotaState>>,
}

struct QuotaState {
    used_bytes: u64,
    reserved_bytes: u64,
    /// Reservations owned by each unpublished batch (Spec §19 / AE5).
    batch_reservations: HashMap<BatchId, u64>,
    soft_warning_emitted: bool,
}

impl QuotaManager {
    pub fn new(config: QuotaConfig) -> Self {
        Self {
            config,
            state: Arc::new(Mutex::new(QuotaState {
                used_bytes: 0,
                reserved_bytes: 0,
                batch_reservations: HashMap::new(),
                soft_warning_emitted: false,
            })),
        }
    }

    /// Computes the physical emergency recovery reserve according to Spec §19:
    /// max(5% of configured quota, configured min_recovery_reserve_bytes).
    /// Under production Default, min_recovery_reserve_bytes is strictly 2 GiB.
    pub fn recovery_reserve_bytes(&self) -> u64 {
        let five_percent = self.config.total_quota_bytes * 5 / 100;
        five_percent.max(self.config.min_recovery_reserve_bytes)
    }

    /// Preallocates emergency recovery reserve physically on disk (Spec §19).
    /// Uses real filesystem allocation via platform-specific APIs.
    pub fn ensure_recovery_reserve_file(&self, root_dir: &Path) -> std::io::Result<()> {
        let reserve_path = root_dir.join("recovery_reserve.bin");
        if !reserve_path.exists() {
            // Open with read and write access so posix_fallocate fd has valid write descriptor
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(true)
                .open(&reserve_path)?;
            let reserve_len = self.recovery_reserve_bytes();

            // Perform real platform preallocation (Windows SetFileInformationByHandle / Unix posix_fallocate)
            preallocate_file(&file, reserve_len)?;
        }
        Ok(())
    }

    /// Transactionally requests a quota reservation for a batch.
    /// Returns Ok(soft_warning_emitted) or Err(QuotaError::HardLimitExceeded).
    pub fn reserve(&self, batch_id: BatchId, bytes: u64) -> Result<bool, QuotaError> {
        let mut state = self.state.lock();

        let hard_limit =
            (self.config.total_quota_bytes * self.config.hard_limit_percent as u64) / 100;
        let soft_limit =
            (self.config.total_quota_bytes * self.config.soft_limit_percent as u64) / 100;

        let projected = state.used_bytes + state.reserved_bytes + bytes;

        if projected > hard_limit {
            let available = hard_limit.saturating_sub(state.used_bytes + state.reserved_bytes);
            return Err(QuotaError::HardLimitExceeded {
                requested_bytes: bytes,
                available_bytes: available,
                owning_batch: batch_id,
            });
        }

        state.reserved_bytes += bytes;
        *state.batch_reservations.entry(batch_id).or_insert(0) += bytes;

        let mut warning = false;
        if projected >= soft_limit && !state.soft_warning_emitted {
            state.soft_warning_emitted = true;
            warning = true;
        }

        Ok(warning)
    }

    /// Commits a reservation into actual usage, charging the owning batch.
    pub fn commit_reservation(&self, batch_id: BatchId, bytes: u64) {
        let mut state = self.state.lock();
        state.reserved_bytes = state.reserved_bytes.saturating_sub(bytes);
        if let Some(entry) = state.batch_reservations.get_mut(&batch_id) {
            *entry = entry.saturating_sub(bytes);
            if *entry == 0 {
                state.batch_reservations.remove(&batch_id);
            }
        }
        state.used_bytes += bytes;
    }

    /// Releases a reservation without committing it (e.g. on abort or failure).
    pub fn release_reservation(&self, batch_id: BatchId, bytes: u64) {
        let mut state = self.state.lock();
        state.reserved_bytes = state.reserved_bytes.saturating_sub(bytes);
        if let Some(entry) = state.batch_reservations.get_mut(&batch_id) {
            *entry = entry.saturating_sub(bytes);
            if *entry == 0 {
                state.batch_reservations.remove(&batch_id);
            }
        }
    }

    /// Bytes currently reserved by an unpublished batch (for abort ownership).
    pub fn reserved_for_batch(&self, batch_id: &BatchId) -> u64 {
        let state = self.state.lock();
        state.batch_reservations.get(batch_id).copied().unwrap_or(0)
    }

    /// Batches that currently hold reservations.
    pub fn batches_with_reservations(&self) -> Vec<BatchId> {
        let state = self.state.lock();
        state.batch_reservations.keys().copied().collect()
    }

    pub fn current_usage(&self) -> (u64, u64) {
        let state = self.state.lock();
        (state.used_bytes, state.reserved_bytes)
    }
}
