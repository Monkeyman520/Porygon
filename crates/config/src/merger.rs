use crate::error::ConfigError;
use crate::paths::{
    find_project_root, resolve_global_config_path_with_env, resolve_project_config_path,
};
use crate::schema::{
    CliOptions, GlobalConfig, ProjectConfig, ResolvedConfig, default_allowed_tools,
    default_daemon_endpoint, default_operator_principal,
};
use crate::validation::{parse_global_config, validate_and_parse_project_config};
use domain::{ProjectId, WorkspaceId};
use std::env;
use std::fs;
use std::path::Path;

/// Resolves the final authoritative configuration profile by merging:
/// CLI Options > Environment Variables > Project Config > Global Config > Built-in Defaults.
/// Uses the process ambient environment.
pub fn resolve_config(
    cli: &CliOptions,
    project_root_override: Option<&Path>,
) -> Result<ResolvedConfig, ConfigError> {
    resolve_config_with_env(cli, project_root_override, |k| env::var(k).ok())
}

/// Resolves configuration profile with an injectable environment lookup function.
/// Enables deterministic, race-free testing and isolation without process-wide environment mutation.
pub fn resolve_config_with_env<F>(
    cli: &CliOptions,
    project_root_override: Option<&Path>,
    env_lookup: F,
) -> Result<ResolvedConfig, ConfigError>
where
    F: Fn(&str) -> Option<String>,
{
    // 1. Load Global Config (using injected environment lookup for deterministic path resolution)
    let global_config = match resolve_global_config_path_with_env(&env_lookup) {
        Ok(path) if path.is_file() => {
            let content = fs::read_to_string(&path).map_err(|source| ConfigError::Io {
                path: path.clone(),
                source,
            })?;
            parse_global_config(&content, &path)?
        }
        _ => GlobalConfig::default(),
    };
    // 2. Discover Project Root
    let project_root = if let Some(root) = &cli.project_root {
        if !root.is_dir() {
            return Err(ConfigError::Io {
                path: root.clone(),
                source: std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "Specified project root does not exist or is not a directory",
                ),
            });
        }
        Some(root.clone())
    } else if let Some(root) = project_root_override {
        if !root.is_dir() {
            return Err(ConfigError::Io {
                path: root.to_path_buf(),
                source: std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "Specified project root does not exist or is not a directory",
                ),
            });
        }
        Some(root.to_path_buf())
    } else if let Ok(cwd) = env::current_dir() {
        find_project_root(&cwd)
    } else {
        None
    };

    // 3. Load Project Config (if project root found and config exists)
    let project_config = if let Some(root) = &project_root {
        if let Some(cfg_path) = resolve_project_config_path(root) {
            let content =
                fs::read_to_string(&cfg_path).map_err(|source| ConfigError::Io {
                    path: cfg_path.clone(),
                    source,
                })?;
            validate_and_parse_project_config(&content, &cfg_path)?
        } else {
            ProjectConfig::default()
        }
    } else {
        ProjectConfig::default()
    };

    // 4. Merge Fields According to Precedence

    // Field: daemon_endpoint
    let daemon_endpoint = cli
        .daemon_endpoint
        .clone()
        .or_else(|| env_lookup("PORYGON_DAEMON_ENDPOINT"))
        .or_else(|| env_lookup("DAEMON_AGENT_ENDPOINT"))
        .or_else(|| global_config.daemon.endpoint.clone())
        .unwrap_or_else(default_daemon_endpoint);

    // Field: operator_principal
    let operator_principal = cli
        .operator_principal
        .clone()
        .or_else(|| env_lookup("PORYGON_AGENT_PRINCIPAL"))
        .or_else(|| env_lookup("AGENT_PRINCIPAL"))
        .or_else(|| global_config.mcp.default_principal.clone())
        .unwrap_or_else(default_operator_principal);

    // Field: project_id (Fail-fast on malformed high-precedence env vars)
    let project_id = if let Some(id) = cli.project_id {
        Some(id)
    } else if let Some(id_str) =
        env_lookup("PORYGON_PROJECT_ID").or_else(|| env_lookup("PROJECT_ID"))
    {
        let parsed = uuid::Uuid::parse_str(&id_str).map_err(ConfigError::InvalidUuid)?;
        Some(ProjectId::from_uuid(parsed))
    } else {
        project_config
            .project
            .as_ref()
            .and_then(|p| p.id)
            .map(ProjectId::from_uuid)
    };

    // Field: workspace_id (Fail-fast on malformed high-precedence env vars)
    let workspace_id = if let Some(id) = cli.workspace_id {
        Some(id)
    } else if let Some(id_str) =
        env_lookup("PORYGON_WORKSPACE_ID").or_else(|| env_lookup("WORKSPACE_ID"))
    {
        let parsed = uuid::Uuid::parse_str(&id_str).map_err(ConfigError::InvalidUuid)?;
        Some(WorkspaceId::from_uuid(parsed))
    } else {
        None
    };

    // Field: allowed_tools
    let allowed_tools = if let Some(cli_tools) = &cli.allowed_tools {
        cli_tools.clone()
    } else {
        let mut tools = global_config
            .mcp
            .allowed_tools
            .unwrap_or_else(default_allowed_tools);

        // Project can further restrict allowed tools
        if let Some(mcp) = &project_config.mcp {
            if let Some(proj_allowed) = &mcp.allowed_tools {
                tools.retain(|t| proj_allowed.contains(t));
            }
            if let Some(proj_disabled) = &mcp.disabled_tools {
                tools.retain(|t| !proj_disabled.contains(t));
            }
        }
        tools
    };

    Ok(ResolvedConfig {
        daemon_endpoint,
        operator_principal,
        project_id,
        workspace_id,
        project_root,
        allowed_tools,
    })
}
