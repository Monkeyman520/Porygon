use crate::editorconfig::{EditorConfigError, EditorConfigResolver};
use crate::git_attributes::{GitAttributesError, GitAttributesResolver};
use crate::resolver::TextPolicyEngine;
use ec4rs::property::EndOfLine;
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ConflictValidationError {
    #[error(
        "Explicit policy conflict for {path}: EditorConfig specifies {ec_eol:?}, but .gitattributes specifies eol={git_eol}"
    )]
    ExplicitEolConflict {
        path: PathBuf,
        ec_eol: String,
        git_eol: String,
    },
    #[error(
        "Incompatible charset conflict for {path}: EditorConfig charset {ec_charset} vs Git working-tree-encoding {git_encoding}"
    )]
    IncompatibleCharsetConflict {
        path: PathBuf,
        ec_charset: String,
        git_encoding: String,
    },
    #[error("EditorConfig error: {0}")]
    EditorConfig(#[from] EditorConfigError),
    #[error("GitAttributes error: {0}")]
    GitAttributes(#[from] GitAttributesError),
}

/// Helper function to validate conflicts directly using shared resolvers.
pub fn validate_path_conflict(
    ec_resolver: &EditorConfigResolver,
    git_resolver: &GitAttributesResolver,
    relative_path: &Path,
) -> Result<(), ConflictValidationError> {
    let ec_props = ec_resolver.resolve_for_path(relative_path)?;
    let git_attrs = git_resolver.resolve_for_path(relative_path)?;

    if let (Some(ec_eol), Some(git_eol)) = (ec_props.end_of_line, &git_attrs.eol) {
        let ec_str = match ec_eol {
            EndOfLine::Lf => "lf",
            EndOfLine::CrLf => "crlf",
            EndOfLine::Cr => "cr",
        };
        let git_str = git_eol.to_lowercase();

        if ec_str != git_str {
            return Err(ConflictValidationError::ExplicitEolConflict {
                path: relative_path.to_path_buf(),
                ec_eol: ec_str.to_string(),
                git_eol: git_str,
            });
        }
    }

    if let (Some(ec_charset), Some(git_enc)) =
        (ec_props.charset, &git_attrs.working_tree_encoding)
    {
        let ec_str = format!("{:?}", ec_charset).to_lowercase();
        let git_str = git_enc.to_lowercase();
        let compatible = ec_str.replace('-', "") == git_str.replace('-', "");
        if !compatible {
            return Err(ConflictValidationError::IncompatibleCharsetConflict {
                path: relative_path.to_path_buf(),
                ec_charset: format!("{:?}", ec_charset),
                git_encoding: git_enc.clone(),
            });
        }
    }

    Ok(())
}

/// Detects unresolvable conflicts between EditorConfig and `.gitattributes` (Spec §12).
/// A conflict between EditorConfig and explicit `.gitattributes eol` blocks sealing.
///
/// Wraps `TextPolicyEngine` to reuse shared resolver caches and eliminate duplicate file loading.
pub struct PolicyValidator {
    engine: TextPolicyEngine,
}

impl PolicyValidator {
    pub fn new(workspace_root: impl AsRef<Path>) -> Self {
        Self {
            engine: TextPolicyEngine::new(workspace_root),
        }
    }

    /// Validates a single path against explicit conflicts.
    pub fn validate_path(&self, relative_path: &Path) -> Result<(), ConflictValidationError> {
        self.engine.validate_path(relative_path)
    }

    /// Validates all paths in a batch manifest to ensure no unresolvable conflicts exist before sealing.
    pub fn validate_manifest<'a, I>(&self, paths: I) -> Result<(), ConflictValidationError>
    where
        I: IntoIterator<Item = &'a Path>,
    {
        self.engine.validate_manifest(paths)
    }
}
