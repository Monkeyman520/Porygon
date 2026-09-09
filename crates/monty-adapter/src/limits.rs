use serde::{Deserialize, Serialize};

/// Configurable resource and execution limits for the Monty worker (Spec §14).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MontyLimits {
    pub max_memory_bytes: u64,
    pub max_cpu_seconds: u64,
    pub wall_clock_timeout_seconds: u64,
    pub max_output_bytes: usize,
}

impl Default for MontyLimits {
    fn default() -> Self {
        Self {
            max_memory_bytes: 256 * 1024 * 1024, // Spec: default 256 MiB
            max_cpu_seconds: 10,                 // Spec: default 10s interpreter budget
            wall_clock_timeout_seconds: 30,      // Supervisor timeout
            max_output_bytes: 10 * 1024 * 1024,  // 10 MiB output limit
        }
    }
}
