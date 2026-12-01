//! Hierarchical configuration engine for Porygon runtime (Spec 0001, ADR 0001, T0020).
//!
//! Provides deterministic resolution with precedence:
//! `CLI > Environment Variables > Project Config > Global Config > Built-in Defaults`.
//! Enforces untrusted project configuration allowlisting to prevent security parameter overrides.

pub mod error;
pub mod merger;
pub mod paths;
pub mod schema;
pub mod validation;

pub use error::ConfigError;
pub use merger::{resolve_config, resolve_config_with_env};
pub use paths::{
    find_project_root, resolve_global_config_path, resolve_global_config_path_with_env,
    resolve_project_config_path,
};
pub use schema::{
    CliOptions, DaemonConfig, GlobalConfig, GlobalMcpConfig, ProjectConfig, ProjectMcpConfig,
    ProjectMetaConfig, ResolvedConfig, default_allowed_tools, default_control_endpoint,
    default_daemon_endpoint, default_data_dir, default_operator_principal, default_quota_bytes,
    default_recovery_reserve_bytes, default_ui_port, default_worker_concurrency,
};
pub use validation::{parse_global_config, validate_and_parse_project_config};
