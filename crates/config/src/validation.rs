use crate::error::ConfigError;
use crate::schema::ProjectConfig;
use std::path::Path;

const ALLOWED_PROJECT_SECTIONS: &[&str] = &["project", "mcp"];

/// Strictly validates and parses untrusted project configuration TOML.
/// Enforces that only allowlisted sections (`[project]`, `[mcp]`) and allowlisted
/// fields are present. Any forbidden section (e.g. `[daemon]`, `[security]`, `[quota]`)
/// or unrecognized field returns `ConfigError::SecurityViolation`.
pub fn validate_and_parse_project_config(
    raw_content: &str,
    path: &Path,
) -> Result<ProjectConfig, ConfigError> {
    let value: toml::Value =
        toml::from_str(raw_content).map_err(|source| ConfigError::TomlParse {
            path: path.to_path_buf(),
            source: Box::new(source),
        })?;

    if let toml::Value::Table(table) = &value {
        for key in table.keys() {
            if !ALLOWED_PROJECT_SECTIONS.contains(&key.as_str()) {
                return Err(ConfigError::SecurityViolation {
                    path: path.to_path_buf(),
                    detail: format!(
                        "Forbidden section '[{key}]' in project configuration. Project files are untrusted and cannot override daemon, security, or quota settings."
                    ),
                });
            }
        }
    }

    let config: ProjectConfig =
        toml::from_str(raw_content).map_err(|source| ConfigError::SecurityViolation {
            path: path.to_path_buf(),
            detail: source.to_string(),
        })?;

    Ok(config)
}

/// Parses global configuration TOML without the untrusted-input restrictions of project files.
pub fn parse_global_config(
    raw_content: &str,
    path: &Path,
) -> Result<crate::schema::GlobalConfig, ConfigError> {
    toml::from_str(raw_content).map_err(|source| ConfigError::TomlParse {
        path: path.to_path_buf(),
        source: Box::new(source),
    })
}
