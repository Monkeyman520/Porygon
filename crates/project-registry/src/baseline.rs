use content_store::{BlobStore, BlobStoreError};
use domain::{BatchId, BatchState, BlobDigest, ProjectId, WorkspaceId};
use git_engine::{ConstrainedGitRunner, FileGitStatus, GitError};
use platform_fs::{ConfinementError, open_confined_file};
use state_store::StateStoreWriter;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum BaselineError {
    #[error("Git error: {0}")]
    Git(#[from] GitError),
    #[error("Blob store error: {0}")]
    BlobStore(#[from] BlobStoreError),
    #[error("Confinement error: {0}")]
    Confinement(#[from] ConfinementError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Concurrency race detected: file '{0}' changed during baseline capture")]
    ConcurrentModification(String),
    #[error(
        "Protected path detected; batch created in WaitingApproval state requiring approval: {0}"
    )]
    ProtectedPathRequiresApproval(String),
    #[error("Quota or bounds exceeded during baseline enumeration: {0}")]
    BoundsExceeded(String),
    #[error("Baseline capture scan timeout exceeded: {0:?}")]
    ScanTimeout(Duration),
}

/// Baseline file entry representing captured bytes at batch creation.
#[derive(Debug, Clone)]
pub struct BaselineEntry {
    pub relative_path: PathBuf,
    pub digest: BlobDigest,
    pub size_bytes: u64,
    pub is_untracked: bool,
    pub requires_approval: bool,
}

/// Immutable baseline capture snapshot for a batch (Spec §10.2).
#[derive(Debug, Clone)]
pub struct BaselineSnapshot {
    pub batch_id: BatchId,
    pub project_id: ProjectId,
    pub workspace_id: WorkspaceId,
    pub base_commit_hash: String,
    pub state: BatchState,
    pub entries: HashMap<PathBuf, BaselineEntry>,
}

/// Configurable resource bounds for baseline capture (Spec §10.2).
#[derive(Debug, Clone)]
pub struct BaselineBounds {
    pub max_file_count: usize,
    pub max_directory_depth: usize,
    pub max_file_size_bytes: u64,
    pub max_total_size_bytes: u64,
    pub scan_timeout: Duration,
}

impl Default for BaselineBounds {
    fn default() -> Self {
        Self {
            max_file_count: 50_000,
            max_directory_depth: 32,
            max_file_size_bytes: 100 * 1024 * 1024, // 100 MiB per file per Spec §25
            max_total_size_bytes: 1024 * 1024 * 1024, // 1 GiB total per baseline
            scan_timeout: Duration::from_secs(60),
        }
    }
}

pub struct BaselineCaptureEngine {
    git_runner: ConstrainedGitRunner,
    blob_store: Arc<BlobStore>,
    state_store: Arc<StateStoreWriter>,
    bounds: BaselineBounds,
    #[cfg(any(test, feature = "test-hooks"))]
    #[allow(clippy::type_complexity)]
    pub read_intercept_hook: Option<Arc<dyn Fn(&Path) + Send + Sync>>,
}

impl BaselineCaptureEngine {
    pub fn new(blob_store: Arc<BlobStore>, state_store: Arc<StateStoreWriter>) -> Self {
        Self {
            git_runner: ConstrainedGitRunner::default(),
            blob_store,
            state_store,
            bounds: BaselineBounds::default(),
            #[cfg(any(test, feature = "test-hooks"))]
            read_intercept_hook: None,
        }
    }

    #[cfg(any(test, feature = "test-hooks"))]
    pub fn with_read_intercept_hook(mut self, hook: Arc<dyn Fn(&Path) + Send + Sync>) -> Self {
        self.read_intercept_hook = Some(hook);
        self
    }

    pub fn with_bounds(mut self, bounds: BaselineBounds) -> Self {
        self.bounds = bounds;
        self
    }

    /// Captures the immutable baseline snapshot for a new batch (Spec §10.2, Plan U4):
    /// 1. Records current HEAD commit hash.
    /// 2. Discovers dirty tracked files and Git-visible non-ignored untracked files via `status -z`.
    /// 3. Checks for protected paths (e.g. `.env`, secret keys); if found, batch enters `WAITING_APPROVAL`.
    /// 4. Checks configurable bounds (file count, directory depth, single file size, total allocation, scan timeout).
    /// 5. Opens files handle-relatively and verifies file handle metadata before and after read to detect races.
    /// 6. Stores captured bytes into the encrypted content store.
    pub fn capture_baseline(
        &self,
        project_id: ProjectId,
        workspace_id: WorkspaceId,
        workspace_root: &Path,
        project_key: &[u8],
    ) -> Result<(BatchId, BaselineSnapshot), BaselineError> {
        let start_time = Instant::now();

        // Step 1: Read HEAD commit
        let base_commit = self.git_runner.read_head_commit(workspace_root)?;

        // Step 2: Read status -z
        let status_raw = self.git_runner.read_status_z(workspace_root)?;
        let status_entries = git_engine::parse_status_z(&status_raw);

        if status_entries.len() > self.bounds.max_file_count {
            return Err(BaselineError::BoundsExceeded(format!(
                "Candidate file count {} exceeds maximum allowed bound of {}",
                status_entries.len(),
                self.bounds.max_file_count
            )));
        }

        let batch_id = BatchId::new_v7();
        let mut snapshot_entries = HashMap::new();
        let mut total_captured_bytes: u64 = 0;
        let mut has_protected_paths = false;

        for entry in status_entries {
            // Check scan timeout bound
            if start_time.elapsed() > self.bounds.scan_timeout {
                return Err(BaselineError::ScanTimeout(self.bounds.scan_timeout));
            }

            let rel_path = entry.path;

            // Check directory depth bound
            let depth = rel_path.components().count();
            if depth > self.bounds.max_directory_depth {
                return Err(BaselineError::BoundsExceeded(format!(
                    "Path '{}' depth {} exceeds maximum allowed directory depth bound of {}",
                    rel_path.display(),
                    depth,
                    self.bounds.max_directory_depth
                )));
            }

            let is_protected = is_protected_path(&rel_path);
            if is_protected {
                has_protected_paths = true;
            }

            // Skip deleted files from physical snapshotting
            if entry.status == FileGitStatus::Deleted {
                continue;
            }

            // Step 4: Handle-relative open and pre-read metadata verification directly on open handle
            let mut file = open_confined_file(workspace_root, &rel_path)?;
            let meta_before = file.metadata()?;
            let mtime_before = meta_before.modified()?;
            let len_before = meta_before.len();

            if len_before > self.bounds.max_file_size_bytes {
                return Err(BaselineError::BoundsExceeded(format!(
                    "File '{}' size {} bytes exceeds single-file limit of {} bytes",
                    rel_path.display(),
                    len_before,
                    self.bounds.max_file_size_bytes
                )));
            }

            total_captured_bytes = total_captured_bytes.saturating_add(len_before);
            if total_captured_bytes > self.bounds.max_total_size_bytes {
                return Err(BaselineError::BoundsExceeded(format!(
                    "Total baseline size {} bytes exceeds total allowed bound of {} bytes",
                    total_captured_bytes, self.bounds.max_total_size_bytes
                )));
            }

            use std::io::Read;
            let mut content = Vec::with_capacity(len_before as usize);
            file.read_to_end(&mut content)?;
            #[cfg(any(test, feature = "test-hooks"))]
            if let Some(hook) = &self.read_intercept_hook {
                hook(workspace_root.join(&rel_path).as_path());
            }

            // Post-read handle metadata verification to detect concurrent external modifications
            let meta_after = file.metadata()?;
            let mtime_after = meta_after.modified()?;
            let len_after = meta_after.len();

            if mtime_before != mtime_after || len_before != len_after {
                return Err(BaselineError::ConcurrentModification(
                    rel_path.display().to_string(),
                ));
            }

            // Step 5: Store captured bytes into encrypted content store
            let digest = self
                .blob_store
                .put_blob(project_id, batch_id, project_key, &content)?;

            snapshot_entries.insert(
                rel_path.clone(),
                BaselineEntry {
                    relative_path: rel_path,
                    digest,
                    size_bytes: content.len() as u64,
                    is_untracked: entry.status == FileGitStatus::Untracked,
                    requires_approval: is_protected,
                },
            );
        }

        // Determine initial state: if sensitive untracked files are present, batch starts in WAITING_APPROVAL (Spec §10.2)
        let initial_state = if has_protected_paths {
            BatchState::WaitingApproval
        } else {
            BatchState::Open
        };

        // Persist all baseline file records and the batch entity in ONE ATOMIC SQLite transaction (Spec §10.2, AE2).
        // Any SQLite failure aborts the entire transaction, leaving no partial SQLite batch record.
        // Pre-written blobs remain unreferenced orphans in ContentStore and are safely reclaimed by reconciliation (Spec §16.3).
        let db_entries: Vec<(String, String, u64, bool, bool)> = snapshot_entries
            .values()
            .map(|e| {
                (
                    e.relative_path.to_string_lossy().to_string(),
                    e.digest.as_str().to_string(),
                    e.size_bytes,
                    e.is_untracked,
                    e.requires_approval,
                )
            })
            .collect();

        self.state_store
            .create_batch_with_baseline(
                batch_id,
                workspace_id,
                project_id,
                initial_state,
                Some(base_commit.clone()),
                db_entries,
            )
            .map_err(|e| BaselineError::Io(std::io::Error::other(e.to_string())))?;

        let snapshot = BaselineSnapshot {
            batch_id,
            project_id,
            workspace_id,
            base_commit_hash: base_commit,
            state: initial_state,
            entries: snapshot_entries,
        };

        Ok((batch_id, snapshot))
    }
}

/// Helper identifying sensitive/protected untracked files requiring explicit human approval.
pub fn is_protected_path(path: &Path) -> bool {
    let path_str = path.to_string_lossy();
    path_str.ends_with(".env")
        || path_str.contains(".env.")
        || path_str.ends_with(".key")
        || path_str.ends_with(".pem")
        || path_str.contains("secret")
}
