use ec4rs::PropertiesSource;
use ec4rs::property::{Charset, EndOfLine};
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum EditorConfigError {
    #[error("I/O error during EditorConfig resolution: {0}")]
    Io(#[from] std::io::Error),
    #[error("EditorConfig parsing error: {0}")]
    Parse(String),
}

/// Normalized EditorConfig properties for a specific file path.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EditorConfigProperties {
    pub end_of_line: Option<EndOfLine>,
    pub insert_final_newline: Option<bool>,
    pub charset: Option<Charset>,
}

/// Clamped EditorConfig resolver enforcing that `.editorconfig` discovery stops
/// at the registered workspace root (Spec §12).
pub struct EditorConfigResolver {
    workspace_root: PathBuf,
}

impl EditorConfigResolver {
    pub fn new(workspace_root: impl AsRef<Path>) -> Self {
        Self {
            workspace_root: workspace_root.as_ref().to_path_buf(),
        }
    }

    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    /// Resolves EditorConfig properties for target file path, strictly clamped at workspace_root.
    /// Traversal collects `.editorconfig` files from target path up to (and including) workspace_root,
    /// stopping immediately if root = true is encountered or when reaching workspace_root.
    pub fn resolve_for_path(
        &self,
        relative_path: &Path,
    ) -> Result<EditorConfigProperties, EditorConfigError> {
        // Prevent path traversal escape (e.g. `../../foo`)
        for component in relative_path.components() {
            if matches!(
                component,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            ) {
                return Err(EditorConfigError::Parse(format!(
                    "Path traverses outside workspace root: {}",
                    relative_path.display()
                )));
            }
        }

        let full_path = self.workspace_root.join(relative_path);
        let target_dir = full_path.parent().unwrap_or(&self.workspace_root);

        // Collect directories from target_dir up to workspace_root.
        // Stop upward traversal if root = true is declared in an .editorconfig.
        let mut dirs = Vec::new();
        let mut curr = target_dir.to_path_buf();
        loop {
            let is_root_dir = curr == self.workspace_root;
            let config_path = curr.join(".editorconfig");
            let has_root_true = if config_path.is_file() {
                if let Ok(content) = std::fs::read_to_string(&config_path) {
                    content.lines().any(|l| {
                        let trimmed = l.trim();
                        trimmed.starts_with("root")
                            && trimmed
                                .split('=')
                                .nth(1)
                                .map(|v| v.trim().eq_ignore_ascii_case("true"))
                                .unwrap_or(false)
                    })
                } else {
                    false
                }
            } else {
                false
            };

            dirs.push(curr.clone());

            if is_root_dir || has_root_true {
                break;
            }

            if let Some(parent) = curr.parent() {
                if !parent.starts_with(&self.workspace_root) {
                    break;
                }
                curr = parent.to_path_buf();
            } else {
                break;
            }
        }

        // EditorConfig precedence: highest ancestor applied first, deeper directories override.
        dirs.reverse();
        let mut props = ec4rs::Properties::new();
        for dir in dirs {
            let config_path = dir.join(".editorconfig");
            if config_path.is_file() {
                let mut config_file = ec4rs::ConfigFile::open(&config_path)
                    .map_err(|e| EditorConfigError::Parse(e.to_string()))?;
                let _ = config_file
                    .apply_to(&mut props, &full_path)
                    .map_err(|e| EditorConfigError::Parse(e.to_string()))?;
            }
        }

        // Extract properties
        let eol = props.get::<EndOfLine>().ok();
        let newline = props
            .get::<ec4rs::property::FinalNewline>()
            .ok()
            .map(|fnl| matches!(fnl, ec4rs::property::FinalNewline::Value(true)));
        let charset = props.get::<Charset>().ok();

        Ok(EditorConfigProperties {
            end_of_line: eol,
            insert_final_newline: newline,
            charset,
        })
    }
}
