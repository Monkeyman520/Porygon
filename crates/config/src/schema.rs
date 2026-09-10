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
            operator_principal: default_operator_principal(),
            project_id: None,
            workspace_id: None,
            project_root: None,
            allowed_tools: default_allowed_tools(),
        }
    }
}
