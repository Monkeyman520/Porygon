use git_engine::{ConstrainedGitRunner, GitError};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum GitAttributesError {
    #[error("Git error: {0}")]
    Git(#[from] GitError),
    #[error("Invalid attribute format: {0}")]
    InvalidFormat(String),
}

/// Resolved Git attributes for a path according to Git attribute resolution (Spec §12).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GitAttributes {
    /// eol attribute (e.g. "lf", "crlf")
    pub eol: Option<String>,
    /// text attribute ("true" / "auto", "false" for -text, or None)
    pub text: Option<String>,
    /// working-tree-encoding attribute (e.g. "UTF-16LE")
    pub working_tree_encoding: Option<String>,
    /// effective core.autocrlf configuration ("true", "false", "input")
    pub core_autocrlf: Option<String>,
    /// effective core.eol configuration ("lf", "crlf", "native")
    pub core_eol: Option<String>,
}

pub struct GitAttributesResolver {
    workspace_root: PathBuf,
    git_runner: ConstrainedGitRunner,
}

impl GitAttributesResolver {
    pub fn new(workspace_root: impl AsRef<Path>) -> Self {
        Self {
            workspace_root: workspace_root.as_ref().to_path_buf(),
            git_runner: ConstrainedGitRunner::default(),
        }
    }

    /// Resolves effective git attributes for a path using `git check-attr -z`.
    pub fn resolve_for_path(
        &self,
        relative_path: &Path,
    ) -> Result<GitAttributes, GitAttributesError> {
        let path_str = relative_path.to_string_lossy();

        // 1. Query path attributes (if inside git repo)
        let out = match self.git_runner.run_git(
            &self.workspace_root,
            &[
                "check-attr",
                "-z",
                "eol",
                "text",
                "working-tree-encoding",
                "--",
                &path_str,
            ],
        ) {
            Ok(bytes) => bytes,
            Err(GitError::CommandFailed {
                code: Some(128),
                stderr,
            }) if stderr.contains("not a git repository") => {
                // When outside a git repository, git check-attr exits 128 with "not a git repository"
                return Ok(GitAttributes::default());
            }
            Err(e) => return Err(GitAttributesError::Git(e)),
        };
        // Output format of `git check-attr -z`:
        // <path>\0<attr>\0<info>\0 ...
        let records: Vec<&[u8]> = out.split(|&b| b == 0).filter(|r| !r.is_empty()).collect();
        let mut attrs_map = HashMap::new();

        let mut i = 0;
        while i + 2 < records.len() {
            let attr = String::from_utf8_lossy(records[i + 1]).to_string();
            let val = String::from_utf8_lossy(records[i + 2]).to_string();
            attrs_map.insert(attr, val);
            i += 3;
        }

        let eol = attrs_map.get("eol").and_then(|v| {
            if v == "unspecified" || v == "unset" {
                None
            } else {
                Some(v.clone())
            }
        });

        let text = attrs_map.get("text").and_then(|v| {
            if v == "unspecified" {
                None
            } else if v == "unset" || v == "false" {
                // git check-attr reports `-text` as `unset`
                Some("false".to_string())
            } else {
                Some(v.clone())
            }
        });

        let working_tree_encoding = attrs_map.get("working-tree-encoding").and_then(|v| {
            if v == "unspecified" || v == "unset" {
                None
            } else {
                Some(v.clone())
            }
        });

        // 2. Query core.autocrlf and core.eol fallback
        let core_autocrlf = self.read_config("core.autocrlf");
        let core_eol = self.read_config("core.eol");

        Ok(GitAttributes {
            eol,
            text,
            working_tree_encoding,
            core_autocrlf,
            core_eol,
        })
    }

    fn read_config(&self, key: &str) -> Option<String> {
        match self
            .git_runner
            .run_git(&self.workspace_root, &["config", "--get", key])
        {
            Ok(out) => {
                let s = String::from_utf8_lossy(&out).trim().to_string();
                if s.is_empty() { None } else { Some(s) }
            }
            Err(_) => None,
        }
    }
}
