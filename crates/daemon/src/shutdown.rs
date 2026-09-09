use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Coordinates the strict ordered graceful shutdown protocol (Spec §24):
/// 1. Stop accepting new IPC mutations.
/// 2. Persist or release unclaimed work.
/// 3. Request cooperative cancellation of transient tasks.
/// 4. Close worker trackers and pools.
/// 5. Checkpoint and close SQLite.
/// 6. Leave durable operations queued or in verifiable recovery states.
#[derive(Debug, Clone)]
pub struct ShutdownController {
    is_shutting_down: Arc<AtomicBool>,
}

impl Default for ShutdownController {
    fn default() -> Self {
        Self::new()
    }
}

impl ShutdownController {
    pub fn new() -> Self {
        Self {
            is_shutting_down: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn is_shutting_down(&self) -> bool {
        self.is_shutting_down.load(Ordering::SeqCst)
    }

    pub fn trigger_shutdown(&self) {
        self.is_shutting_down.store(true, Ordering::SeqCst);
    }
}
