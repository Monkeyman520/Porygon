use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StorageQuotaView {
    pub logical_bytes: u64,
    pub physical_bytes: u64,
    pub total_quota_bytes: u64,
    pub recovery_reserve_bytes: u64,
    pub soft_warning_bytes: u64,
    pub hard_limit_bytes: u64,
    pub usage_percentage: f64,
    pub is_soft_warning_exceeded: bool,
    pub is_hard_limit_exceeded: bool,
    pub status_badge: String,
}

pub struct StorageVisualizer;

impl StorageVisualizer {
    /// Computes storage capacity bar showing soft warning (80%), hard limit (95%), recovery reserve, and GC triggers (Spec §19).
    pub fn compute_view(
        logical_bytes: u64,
        physical_bytes: u64,
        total_quota_bytes: u64,
    ) -> StorageQuotaView {
        // Recovery reserve: max(5% of quota, 2 GiB)
        let recovery_reserve = (total_quota_bytes / 20).max(2 * 1024 * 1024 * 1024);
        let soft_warning = (total_quota_bytes as f64 * 0.80) as u64;
        let hard_limit = (total_quota_bytes as f64 * 0.95) as u64;

        let usage_percentage = if total_quota_bytes > 0 {
            (physical_bytes as f64 / total_quota_bytes as f64) * 100.0
        } else {
            0.0
        };

        let is_soft_warning_exceeded = physical_bytes >= soft_warning;
        let is_hard_limit_exceeded = physical_bytes >= hard_limit;

        let status_badge = if is_hard_limit_exceeded {
            "CRITICAL: HARD QUOTA EXCEEDED (95%)".to_string()
        } else if is_soft_warning_exceeded {
            "WARNING: SOFT QUOTA EXCEEDED (80%)".to_string()
        } else {
            "HEALTHY".to_string()
        };

        StorageQuotaView {
            logical_bytes,
            physical_bytes,
            total_quota_bytes,
            recovery_reserve_bytes: recovery_reserve,
            soft_warning_bytes: soft_warning,
            hard_limit_bytes: hard_limit,
            usage_percentage,
            is_soft_warning_exceeded,
            is_hard_limit_exceeded,
            status_badge,
        }
    }
}
