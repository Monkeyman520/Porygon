use domain::{BatchId, BlobDigest, FileMetadata, ProjectId, WorkspaceId};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum VfsError {
    #[error("File not found in batch VFS: {0}")]
    FileNotFound(PathBuf),
    #[error("File already exists in batch VFS: {0}")]
    FileAlreadyExists(PathBuf),
    #[error(
        "Optimistic concurrency error for {path}: expected version {expected}, actual {actual}"
    )]
    OptimisticConcurrencyError {
        path: PathBuf,
        expected: String,
        actual: String,
    },
    #[error("Ambiguous patch: search target matched {count} times (expected 1) in {path}")]
    AmbiguousPatch { path: PathBuf, count: usize },
    #[error("Patch target not found in {path}")]
    PatchNotFound { path: PathBuf },
    #[error("Invalid path: {0}")]
    InvalidPath(String),
    #[error("State store error: {0}")]
    StateStore(#[from] state_store::StateStoreError),
    #[error("Content store error: {0}")]
    ContentStore(#[from] content_store::LinearizationError),
    #[error("Blob store error: {0}")]
    BlobStore(#[from] content_store::BlobStoreError),
    #[error("Envelope encryption/decryption error: {0}")]
    Envelope(#[from] content_store::EnvelopeError),
    #[error("Text policy resolution error: {0}")]
    TextPolicy(#[from] text_policy::PolicyResolutionError),
    #[error("SQLite query error: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

/// A resolved file entry in the batch virtual filesystem view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileVfsEntry {
    pub(crate) relative_path: PathBuf,
    pub(crate) blob_digest: BlobDigest,
    pub(crate) size_bytes: u64,
    pub(crate) mode: u32,
    pub(crate) is_symlink: bool,
    pub(crate) symlink_target: Option<String>,
    pub(crate) is_untracked: bool,
    pub(crate) requires_approval: bool,
    pub(crate) last_change_sequence: u64,
}

impl FileVfsEntry {
    pub fn relative_path(&self) -> &Path {
        &self.relative_path
    }

    pub fn blob_digest(&self) -> &BlobDigest {
        &self.blob_digest
    }

    pub fn size_bytes(&self) -> u64 {
        self.size_bytes
    }

    pub fn mode(&self) -> u32 {
        self.mode
    }

    pub fn is_symlink(&self) -> bool {
        self.is_symlink
    }

    pub fn symlink_target(&self) -> Option<&str> {
        self.symlink_target.as_deref()
    }

    pub fn is_untracked(&self) -> bool {
        self.is_untracked
    }

    pub fn requires_approval(&self) -> bool {
        self.requires_approval
    }

    pub fn last_change_sequence(&self) -> u64 {
        self.last_change_sequence
    }
}

/// Normalizes a project-relative path (converting Windows backslashes to forward slashes, stripping leading slashes).
pub fn normalize_relative_path(path: &Path) -> Result<PathBuf, VfsError> {
    let mut components = Vec::new();
    for comp in path.components() {
        match comp {
            std::path::Component::Normal(c) => components.push(c.to_string_lossy().to_string()),
            std::path::Component::CurDir => continue,
            std::path::Component::ParentDir => {
                if components.is_empty() {
                    return Err(VfsError::InvalidPath(format!(
                        "Path traverses above project root: {}",
                        path.display()
                    )));
                }
                components.pop();
            }
            _ => {
                return Err(VfsError::InvalidPath(format!(
                    "Path contains root or prefix component: {}",
                    path.display()
                )));
            }
        }
    }
    if components.is_empty() {
        return Err(VfsError::InvalidPath("Empty relative path".to_string()));
    }
    Ok(PathBuf::from(components.join("/")))
}

/// Compares two relative paths case-insensitively for Windows compatibility.
pub fn path_equals_case_aware(p1: &Path, p2: &Path) -> bool {
    #[cfg(windows)]
    {
        p1.to_string_lossy().to_lowercase() == p2.to_string_lossy().to_lowercase()
    }
    #[cfg(not(windows))]
    {
        p1 == p2
    }
}
pub struct BatchVfs {
    project_id: ProjectId,
    workspace_id: WorkspaceId,
    batch_id: BatchId,
    base_commit_hash: Option<String>,
    workspace_root: Option<PathBuf>,
    pub(crate) files: HashMap<PathBuf, FileVfsEntry>,
    pub(crate) deleted_paths: HashSet<PathBuf>,
    pub(crate) current_head_sequence: u64,
}

impl BatchVfs {
    /// Loads the virtual filesystem view from the typed StateStoreReader,
    /// populating `workspace_root` for Lazy Git Baseline Fallback (ADR 0002).
    pub fn load_from_reader(
        reader: &state_store::StateStoreReader,
        batch_id: BatchId,
    ) -> Result<Self, VfsError> {
        let snapshot = reader
            .get_batch_vfs_snapshot(batch_id)?
            .ok_or_else(|| VfsError::InvalidPath(format!("Batch not found: {batch_id}")))?;
        let ws_root = reader
            .get_workspace(snapshot.workspace_id)?
            .map(|w| PathBuf::from(w.canonical_root));
        let mut vfs = Self::from_snapshot(snapshot)?;
        vfs.workspace_root = ws_root;
        Ok(vfs)
    }

    /// Pure in-memory constructor building BatchVfs from a typed snapshot.
    pub fn from_snapshot(snapshot: state_store::BatchVfsSnapshot) -> Result<Self, VfsError> {
        let mut files: HashMap<PathBuf, FileVfsEntry> = HashMap::new();
        let mut deleted_paths: HashSet<PathBuf> = HashSet::new();

        // 1. Overlay baseline entries
        for entry in snapshot.baseline_entries {
            let rel_path = PathBuf::from(&entry.relative_path);
            files.insert(
                rel_path.clone(),
                FileVfsEntry {
                    relative_path: rel_path,
                    blob_digest: BlobDigest::new(&entry.blob_digest),
                    size_bytes: entry.size_bytes,
                    mode: 0o644,
                    is_symlink: false,
                    symlink_target: None,
                    is_untracked: entry.is_untracked,
                    requires_approval: entry.requires_approval,
                    last_change_sequence: 0,
                },
            );
        }

        // 2. Replay committed ChangeBlobs in sequence order
        let mut current_seq = 0;
        for row in snapshot.change_blobs {
            current_seq = row.sequence;
            let orig_path = PathBuf::from(&row.original_path);
            let target_path = PathBuf::from(&row.project_relative_path);

            let meta: Option<FileMetadata> = row
                .after_metadata_json
                .as_deref()
                .and_then(|m| serde_json::from_str(m).ok());
            let mode = meta.as_ref().map(|m| m.mode).unwrap_or(0o644);
            let is_symlink = meta.as_ref().map(|m| m.is_symlink).unwrap_or(false);
            let symlink_target = meta.as_ref().and_then(|m| m.symlink_target.clone());

            match row.change_type.as_str() {
                "Create" | "Replace" | "ApplyPatch" => {
                    deleted_paths.retain(|p| !path_equals_case_aware(p, &target_path));
                    let digest = BlobDigest::new(row.after_blob.unwrap_or_default());
                    let size = meta.as_ref().map(|m| m.size_bytes).unwrap_or(0);
                    files.insert(
                        target_path.clone(),
                        FileVfsEntry {
                            relative_path: target_path,
                            blob_digest: digest,
                            size_bytes: size,
                            mode,
                            is_symlink,
                            symlink_target,
                            is_untracked: false,
                            requires_approval: false,
                            last_change_sequence: row.sequence,
                        },
                    );
                }
                "Delete" => {
                    files.retain(|k, _| k != &orig_path && k != &target_path);
                    deleted_paths.insert(orig_path);
                    deleted_paths.insert(target_path);
                }
                "Rename" => {
                    files.retain(|k, _| k != &orig_path);
                    deleted_paths.insert(orig_path);
                    deleted_paths.retain(|p| !path_equals_case_aware(p, &target_path));
                    let digest = BlobDigest::new(row.after_blob.unwrap_or_default());
                    let size = meta.as_ref().map(|m| m.size_bytes).unwrap_or(0);
                    files.insert(
                        target_path.clone(),
                        FileVfsEntry {
                            relative_path: target_path,
                            blob_digest: digest,
                            size_bytes: size,
                            mode,
                            is_symlink,
                            symlink_target,
                            is_untracked: false,
                            requires_approval: false,
                            last_change_sequence: row.sequence,
                        },
                    );
                }
                "ChangeMode" => {
                    if let Some(entry) = files.get_mut(&orig_path) {
                        entry.mode = mode;
                        entry.last_change_sequence = row.sequence;
                    }
                }
                "ChangeSymlink" => {
                    if let Some(entry) = files.get_mut(&orig_path) {
                        entry.is_symlink = true;
                        entry.symlink_target = symlink_target;
                        entry.last_change_sequence = row.sequence;
                    }
                }
                _ => {}
            }
        }

        Ok(Self {
            project_id: snapshot.project_id,
            workspace_id: snapshot.workspace_id,
            batch_id: snapshot.batch_id,
            base_commit_hash: snapshot.base_commit_hash,
            workspace_root: None,
            files,
            deleted_paths,
            current_head_sequence: snapshot.head_revision.max(current_seq),
        })
    }

    pub fn with_workspace_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.workspace_root = Some(root.into());
        self
    }

    pub fn workspace_root(&self) -> Option<&Path> {
        self.workspace_root.as_deref()
    }

    pub fn is_deleted(&self, path: &Path) -> bool {
        self.deleted_paths
            .iter()
            .any(|p| path_equals_case_aware(p, path))
    }

    /// Lazy Git Baseline Fallback (ADR 0002): reads an unmodified committed file strictly
    /// from the batch's immutable `base_commit_hash` via `ConstrainedGitRunner` without
    /// touching live mutable working-tree files.
    pub fn read_lazy_git_baseline(
        &self,
        normalized_path: &Path,
    ) -> Result<Option<(Vec<u8>, crate::file_tools::VersionToken, u32)>, VfsError> {
        if self.is_deleted(normalized_path) {
            return Ok(None);
        }
        let (Some(commit), Some(ws_root)) = (&self.base_commit_hash, &self.workspace_root) else {
            return Ok(None);
        };
        let git_path = normalized_path.to_string_lossy().replace('\\', "/");
        let spec = format!("{commit}:{git_path}");
        let runner = git_engine::ConstrainedGitRunner::default();
        match runner.run_git(ws_root, &["cat-file", "-p", &spec]) {
            Ok(stdout) => {
                use sha2::{Digest, Sha256};
                let mut h = Sha256::new();
                h.update(&stdout);
                let sha = hex::encode(h.finalize());
                let token = crate::file_tools::VersionToken(format!("git:{sha}"));
                Ok(Some((stdout, token, 0o644)))
            }
            Err(_) => Ok(None),
        }
    }

    pub fn project_id(&self) -> ProjectId {
        self.project_id
    }

    pub fn workspace_id(&self) -> WorkspaceId {
        self.workspace_id
    }

    pub fn batch_id(&self) -> BatchId {
        self.batch_id
    }

    pub fn base_commit_hash(&self) -> Option<&str> {
        self.base_commit_hash.as_deref()
    }

    pub fn current_head_sequence(&self) -> u64 {
        self.current_head_sequence
    }

    pub fn list_files(&self) -> Vec<&FileVfsEntry> {
        let mut list: Vec<&FileVfsEntry> = self.files.values().collect();
        list.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
        list
    }

    pub fn get_file(&self, path: &Path) -> Option<&FileVfsEntry> {
        // Try exact match first
        if let Some(entry) = self.files.get(path) {
            return Some(entry);
        }
        // Try case-aware search
        for (k, v) in &self.files {
            if path_equals_case_aware(k, path) {
                return Some(v);
            }
        }
        None
    }

    pub fn contains_file(&self, path: &Path) -> bool {
        self.get_file(path).is_some()
    }
}
