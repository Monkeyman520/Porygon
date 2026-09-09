use crate::editorconfig::EditorConfigResolver;
use crate::git_attributes::GitAttributesResolver;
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
    EditorConfig(#[from] crate::editorconfig::EditorConfigError),
    #[error("GitAttributes error: {0}")]
    GitAttributes(#[from] crate::git_attributes::GitAttributesError),
}

/// Detects unresolvable conflicts between EditorConfig and `.gitattributes` (Spec §12).
/// A conflict between EditorConfig and explicit `.gitattributes eol` blocks sealing.
pub struct PolicyValidator {
    workspace_root: PathBuf,
    ec_resolver: EditorConfigResolver,
    git_resolver: GitAttributesResolver,
}

impl PolicyValidator {
    pub fn new(workspace_root: impl AsRef<Path>) -> Self {
        let root = workspace_root.as_ref().to_path_buf();
        Self {
            workspace_root: root.clone(),
            ec_resolver: EditorConfigResolver::new(&root),
            git_resolver: GitAttributesResolver::new(&root),
        }
    }

    /// Validates a single path against explicit conflicts.
    pub fn validate_path(&self, relative_path: &Path) -> Result<(), ConflictValidationError> {
        let ec_props = self.ec_resolver.resolve_for_path(relative_path)?;
        let git_attrs = self.git_resolver.resolve_for_path(relative_path)?;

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

    /// Validates all paths in a batch manifest to ensure no unresolvable conflicts exist before sealing.
    pub fn validate_manifest<'a, I>(&self, paths: I) -> Result<(), ConflictValidationError>
    where
        I: IntoIterator<Item = &'a Path>,
    {
        for path in paths {
            self.validate_path(path)?;
        }
        Ok(())
    }
}
