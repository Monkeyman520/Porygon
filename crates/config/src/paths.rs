use crate::error::ConfigError;
use std::env;
use std::path::{Path, PathBuf};

/// Resolves the standard OS-specific path for global configuration using ambient environment.
pub fn resolve_global_config_path() -> Result<PathBuf, ConfigError> {
    resolve_global_config_path_with_env(|k| env::var(k).ok())
}

/// Resolves the standard OS-specific path for global configuration using an injectable environment lookup.
/// - Windows: `%LOCALAPPDATA%\Porygon\config.toml`, fallback `%USERPROFILE%\AppData\Local\Porygon\config.toml`, or `%HOME%\.porygon\config.toml`.
/// - Unix / macOS: `$XDG_CONFIG_HOME/porygon/config.toml`, fallback `$HOME/.config/porygon/config.toml`.
pub fn resolve_global_config_path_with_env<F>(env_lookup: F) -> Result<PathBuf, ConfigError>
where
    F: Fn(&str) -> Option<String>,
{
    #[cfg(windows)]
    {
        if let Some(local_app_data) = env_lookup("LOCALAPPDATA") {
            let path = PathBuf::from(local_app_data)
                .join("Porygon")
                .join("config.toml");
            return Ok(path);
        }
        if let Some(user_profile) = env_lookup("USERPROFILE") {
            let path = PathBuf::from(user_profile)
                .join("AppData")
                .join("Local")
                .join("Porygon")
                .join("config.toml");
            return Ok(path);
        }
        if let Some(home) = env_lookup("HOME") {
            let path = PathBuf::from(home).join(".porygon").join("config.toml");
            return Ok(path);
        }
        Err(ConfigError::MissingUserDirectory)
    }
    #[cfg(not(windows))]
    {
        if let Some(xdg) = env_lookup("XDG_CONFIG_HOME") {
            let path = PathBuf::from(xdg).join("porygon").join("config.toml");
            return Ok(path);
        }
        if let Some(home) = env_lookup("HOME") {
            let path = PathBuf::from(home)
                .join(".config")
                .join("porygon")
                .join("config.toml");
            return Ok(path);
        }
        Err(ConfigError::MissingUserDirectory)
    }
}

/// Discovers the project root directory by searching upwards from `start_dir` for
/// 1) `<ancestor>/.porygon/config.toml`
/// 2) `<ancestor>/porygon.toml`
/// 3) `<ancestor>/.git`
pub fn find_project_root(start_dir: &Path) -> Option<PathBuf> {
    let mut current = if start_dir.is_relative() {
        env::current_dir().ok()?.join(start_dir)
    } else {
        start_dir.to_path_buf()
    };

    loop {
        if current.join(".porygon").join("config.toml").is_file() {
            return Some(current);
        }
        if current.join("porygon.toml").is_file() {
            return Some(current);
        }
        if current.join(".git").exists() {
            return Some(current);
        }
        if !current.pop() {
            break;
        }
    }
    None
}

/// Resolves the candidate project configuration file for a given project root.
/// Prefers `.porygon/config.toml`, falls back to `porygon.toml`.
pub fn resolve_project_config_path(project_root: &Path) -> Option<PathBuf> {
    let preferred = project_root.join(".porygon").join("config.toml");
    if preferred.is_file() {
        return Some(preferred);
    }
    let fallback = project_root.join("porygon.toml");
    if fallback.is_file() {
        return Some(fallback);
    }
    None
}
