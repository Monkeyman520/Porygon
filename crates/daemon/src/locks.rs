use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum LockError {
    #[error("Project lock contention: project {0} is currently locked by another operation")]
    Contended(String),
}

/// Project-level concurrency controller enforcing single-writer exclusivity across batches and operations (Spec §17, §24).
#[derive(Debug, Default, Clone)]
pub struct ProjectLockManager {
    locks: Arc<Mutex<HashMap<String, String>>>, // project_id -> holding_operation_id
}

impl ProjectLockManager {
    pub fn new() -> Self {
        Self {
            locks: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Attempts to acquire the exclusive project lock for an operation.
    pub fn try_acquire(
        &self,
        project_id: &str,
        operation_id: &str,
    ) -> Result<ProjectLockGuard, LockError> {
        let mut map = self.locks.lock().unwrap();
        if let Some(holding_op) = map.get(project_id) {
            if holding_op != operation_id {
                return Err(LockError::Contended(project_id.to_string()));
            }
        }

        map.insert(project_id.to_string(), operation_id.to_string());
        Ok(ProjectLockGuard {
            project_id: project_id.to_string(),
            manager: self.clone(),
        })
    }

    pub fn is_locked(&self, project_id: &str) -> bool {
        let map = self.locks.lock().unwrap();
        map.contains_key(project_id)
    }

    fn release(&self, project_id: &str) {
        let mut map = self.locks.lock().unwrap();
        map.remove(project_id);
    }
}

/// RAII guard that automatically releases the project lock on drop.
pub struct ProjectLockGuard {
    project_id: String,
    manager: ProjectLockManager,
}

impl Drop for ProjectLockGuard {
    fn drop(&mut self) {
        self.manager.release(&self.project_id);
    }
}
