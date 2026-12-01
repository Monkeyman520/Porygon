use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum CapacityError {
    #[error("Agent operation queue saturated: active {active}, limit {limit}")]
    AgentQueueSaturated { active: usize, limit: usize },
    #[error("Control capacity saturated: active {active}, limit {limit}")]
    ControlCapacitySaturated { active: usize, limit: usize },
}

/// Held for the lifetime of an admitted operation.
#[allow(dead_code)]
pub enum ActivePermit {
    Agent(AgentPermit),
    Control(ControlPermit),
}

/// Fair scheduling capacity controller (Spec §20, §24).
/// Guarantees that high Agent load cannot starve human approval, cancellation, or recovery requests.
#[derive(Debug, Clone)]
pub struct CapacityController {
    agent_active: Arc<AtomicUsize>,
    agent_limit: usize,
    control_active: Arc<AtomicUsize>,
    control_limit: usize,
}

impl CapacityController {
    pub fn new(agent_limit: usize, control_limit: usize) -> Self {
        Self {
            agent_active: Arc::new(AtomicUsize::new(0)),
            agent_limit,
            control_active: Arc::new(AtomicUsize::new(0)),
            control_limit,
        }
    }

    /// Acquires an Agent execution permit, failing if limit is reached.
    pub fn acquire_agent_permit(&self) -> Result<AgentPermit, CapacityError> {
        let current = self.agent_active.load(Ordering::SeqCst);
        if current >= self.agent_limit {
            return Err(CapacityError::AgentQueueSaturated {
                active: current,
                limit: self.agent_limit,
            });
        }

        self.agent_active.fetch_add(1, Ordering::SeqCst);
        Ok(AgentPermit {
            active: self.agent_active.clone(),
        })
    }

    /// Acquires a reserved Control execution permit, completely isolated from Agent queues.
    pub fn acquire_control_permit(&self) -> Result<ControlPermit, CapacityError> {
        let current = self.control_active.load(Ordering::SeqCst);
        if current >= self.control_limit {
            return Err(CapacityError::ControlCapacitySaturated {
                active: current,
                limit: self.control_limit,
            });
        }

        self.control_active.fetch_add(1, Ordering::SeqCst);
        Ok(ControlPermit {
            active: self.control_active.clone(),
        })
    }

    pub fn agent_active_count(&self) -> usize {
        self.agent_active.load(Ordering::SeqCst)
    }

    pub fn control_active_count(&self) -> usize {
        self.control_active.load(Ordering::SeqCst)
    }
}

pub struct AgentPermit {
    active: Arc<AtomicUsize>,
}

impl Drop for AgentPermit {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::SeqCst);
    }
}

pub struct ControlPermit {
    active: Arc<AtomicUsize>,
}

impl Drop for ControlPermit {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::SeqCst);
    }
}
