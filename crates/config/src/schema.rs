use domain::{ProjectId, WorkspaceId};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Standard platform default for daemon Agent IPC endpoint.
pub fn default_daemon_endpoint() -> String {
    #[cfg(windows)]
    {
        r"\\.\pipe\porygon_agent_default".to_string()
    }
    #[cfg(unix)]
    {
        "/tmp/porygon_agent_default.sock".to_string()
    }
}

/// Standard platform default for daemon Trusted Control IPC endpoint.
pub fn default_control_endpoint() -> String {
    #[cfg(windows)]
    {
        r"\\.\pipe\porygon_control".to_string()
    }
    #[cfg(unix)]
    {
        "/tmp/porygon_control.sock".to_string()
    }
}

pub fn default_data_dir() -> PathBuf {
    #[cfg(windows)]
    {
        std::env::var("LOCALAPPDATA")
            .map(|d| PathBuf::from(d).join("Porygon").join("data"))
            .unwrap_or_else(|_| PathBuf::from(".porygon-data"))
    }
    #[cfg(unix)]
    {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            if !xdg.is_empty() {
                return PathBuf::from(xdg).join("porygon");
            }
        }
        std::env::var("HOME")
            .map(|h| {
                PathBuf::from(h)
                    .join(".local")
                    .join("share")
                    .join("porygon")
            })
            .unwrap_or_else(|_| PathBuf::from(".porygon-data"))
    }
}

pub fn default_quota_bytes() -> u64 {
    10 * 1024 * 1024 * 1024 // 10 GiB
}

pub fn default_recovery_reserve_bytes() -> u64 {
    2 * 1024 * 1024 * 1024 // 2 GiB
}

pub fn default_worker_concurrency() -> usize {
    2
}

pub fn default_ui_port() -> u16 {
    0
}

pub fn default_operator_principal() -> String {
    "mcp-agent".to_string()
}

pub fn default_allowed_tools() -> Vec<String> {
    vec![
        "read_file".to_string(),
        "write_file".to_string(),
        "git".to_string(),
        "monty".to_string(),
        "batch".to_string(),
    ]
}

/// Global user-level configuration (e.g. `~/.config/porygon/config.toml` or `%LOCALAPPDATA%\Porygon\config.toml`).
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct GlobalConfig {
    #[serde(default)]
    pub daemon: DaemonConfig,
    #[serde(default)]
    pub mcp: GlobalMcpConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct DaemonConfig {
    pub endpoint: Option<String>,
    pub control_endpoint: Option<String>,
    pub data_dir: Option<PathBuf>,
    pub quota_bytes: Option<u64>,
    pub recovery_reserve_bytes: Option<u64>,
    pub worker_concurrency: Option<usize>,
    pub ui_port: Option<u16>,
    pub connect_timeout_secs: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct GlobalMcpConfig {
    pub default_principal: Option<String>,
    pub log_level: Option<String>,
    pub allowed_tools: Option<Vec<String>>,
}

/// Project-level configuration residing inside repository (`.porygon/config.toml` or `porygon.toml`).
/// Treated as untrusted input: strictly rejects unknown fields and unauthorized override attempts.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProjectConfig {
    #[serde(default)]
    pub project: Option<ProjectMetaConfig>,
    #[serde(default)]
    pub mcp: Option<ProjectMcpConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProjectMetaConfig {
    pub id: Option<uuid::Uuid>,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProjectMcpConfig {
    pub allowed_tools: Option<Vec<String>>,
    pub disabled_tools: Option<Vec<String>>,
}

/// Command-line flag options passed by the caller (highest precedence).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CliOptions {
    pub daemon_endpoint: Option<String>,
    pub control_endpoint: Option<String>,
    pub data_dir: Option<PathBuf>,
    pub quota_bytes: Option<u64>,
    pub recovery_reserve_bytes: Option<u64>,
    pub worker_concurrency: Option<usize>,
    pub ui_port: Option<u16>,
    pub operator_principal: Option<String>,
    pub project_root: Option<PathBuf>,
    pub project_id: Option<ProjectId>,
    pub workspace_id: Option<WorkspaceId>,
    pub allowed_tools: Option<Vec<String>>,
}

/// Authoritative resolved runtime configuration profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedConfig {
    pub daemon_endpoint: String,
    pub control_endpoint: String,
    pub data_dir: PathBuf,
    pub quota_bytes: u64,
    pub recovery_reserve_bytes: u64,
    pub worker_concurrency: usize,
    pub ui_port: u16,
    pub operator_principal: String,
    pub project_id: Option<ProjectId>,
    pub workspace_id: Option<WorkspaceId>,
    pub project_root: Option<PathBuf>,
    pub allowed_tools: Vec<String>,
}

impl Default for ResolvedConfig {
    fn default() -> Self {
        Self {
            daemon_endpoint: default_daemon_endpoint(),
            control_endpoint: default_control_endpoint(),
            data_dir: default_data_dir(),
            quota_bytes: default_quota_bytes(),
            recovery_reserve_bytes: default_recovery_reserve_bytes(),
            worker_concurrency: default_worker_concurrency(),
            ui_port: default_ui_port(),
            operator_principal: default_operator_principal(),
            project_id: None,
            workspace_id: None,
            project_root: None,
            allowed_tools: default_allowed_tools(),
        }
    }
}
