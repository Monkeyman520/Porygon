use domain::{ProjectId, SecurityGrade, WorkspaceId};
use git_engine::{ConstrainedGitRunner, GitError};
use platform_fs::{probe_volume_identity, probe_workspace_security_grade};
use state_store::{ProjectRegistrationRequest, StateStoreError, StateStoreWriter};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum RegistryError {
    #[error("Store error: {0}")]
    Store(#[from] StateStoreError),
    #[error("Git error during registration: {0}")]
    Git(#[from] GitError),
    #[error("I/O or volume identification error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Path error: {0}")]
    InvalidPath(String),
}

#[derive(Debug, Clone)]
pub struct RegisteredWorkspace {
    pub workspace_id: WorkspaceId,
    pub project_id: ProjectId,
    pub canonical_root: PathBuf,
    pub volume_id: String,
    pub security_grade: SecurityGrade,
    pub git_head_commit: String,
}

pub struct ProjectRegistryService {
    state_store: Arc<StateStoreWriter>,
    git_runner: ConstrainedGitRunner,
}

impl ProjectRegistryService {
    pub fn new(state_store: Arc<StateStoreWriter>) -> Self {
        Self {
            state_store,
            git_runner: ConstrainedGitRunner::default(),
        }
    }

    /// Atomically registers a logical project and its concrete workspace checkout (Spec §9, Plan U4).
    /// Fail-closed: returns explicit error if volume identification or Git HEAD commit fails.
    pub fn register_project(
        &self,
        project_name: impl Into<String>,
        workspace_path: impl AsRef<Path>,
    ) -> Result<(ProjectId, RegisteredWorkspace), RegistryError> {
        let path = workspace_path.as_ref();
        let canonical_root = path
            .canonicalize()
            .map_err(|e| RegistryError::InvalidPath(format!("{}: {}", path.display(), e)))?;

        let security_grade = probe_workspace_security_grade(&canonical_root);
        // Fail-closed on volume identity error
        let volume_id = probe_volume_identity(&canonical_root)?;

        // Fail-closed on Git HEAD commit error (Spec §9: registration MUST record Git identity)
        let git_head_commit = self.git_runner.read_head_commit(&canonical_root)?;

        let project_id = ProjectId::new_v7();
        let workspace_id = WorkspaceId::new_v7();

        let req = ProjectRegistrationRequest::new(
            project_id,
            project_name,
            workspace_id,
            canonical_root.to_string_lossy().to_string(),
            volume_id.clone(),
            format!("{:?}", security_grade),
            Some(git_head_commit.clone()),
        );

        // Atomically record project and workspace in one single SQLite transaction
        self.state_store.register_project_and_workspace(req)?;

        let registered = RegisteredWorkspace {
            workspace_id,
            project_id,
            canonical_root,
            volume_id,
            security_grade,
            git_head_commit,
        };

        Ok((project_id, registered))
    }
}
