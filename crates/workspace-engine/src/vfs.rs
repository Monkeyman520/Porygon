use domain::{BatchId, BlobDigest, FileMetadata, ProjectId, WorkspaceId};
use rusqlite::Connection;
use std::collections::HashMap;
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
    pub relative_path: PathBuf,
    pub blob_digest: BlobDigest,
    pub size_bytes: u64,
    pub mode: u32,
    pub is_symlink: bool,
    pub symlink_target: Option<String>,
    pub is_untracked: bool,
    pub requires_approval: bool,
    pub last_change_sequence: u64,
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
    pub(crate) files: HashMap<PathBuf, FileVfsEntry>,
    pub(crate) current_head_sequence: u64,
}

impl BatchVfs {
    /// Loads the virtual filesystem view directly from SQLite (baseline_entries + change_blobs).
    pub fn load_from_db(conn: &Connection, batch_id: BatchId) -> Result<Self, VfsError> {
        // Query batch header
        let mut batch_stmt = conn.prepare(
            "SELECT project_id, workspace_id, base_commit_hash, head_revision FROM batches WHERE batch_id = ?1",
        )?;
        let (proj_id_str, ws_id_str, base_commit_hash, head_rev): (
            String,
            String,
            Option<String>,
            u64,
        ) = batch_stmt.query_row(rusqlite::params![batch_id.to_string()], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, i64>(3)? as u64))
        })?;

        let project_id = ProjectId::from_uuid(
            uuid::Uuid::parse_str(&proj_id_str)
                .map_err(|e| VfsError::InvalidPath(e.to_string()))?,
        );
        let workspace_id = WorkspaceId::from_uuid(
            uuid::Uuid::parse_str(&ws_id_str).map_err(|e| VfsError::InvalidPath(e.to_string()))?,
        );

        let mut files: HashMap<PathBuf, FileVfsEntry> = HashMap::new();

        // 1. Overlay baseline entries
        let mut base_stmt = conn.prepare(
            "SELECT relative_path, blob_digest, size_bytes, is_untracked, requires_approval
             FROM baseline_entries WHERE batch_id = ?1 ORDER BY relative_path ASC",
        )?;
        let base_rows = base_stmt.query_map(rusqlite::params![batch_id.to_string()], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)? as u64,
                r.get::<_, i64>(3)? != 0,
                r.get::<_, i64>(4)? != 0,
            ))
        })?;

        for row in base_rows {
            let (rel_str, digest_str, size_bytes, is_untracked, requires_approval) = row?;
            let rel_path = PathBuf::from(&rel_str);
            files.insert(
                rel_path.clone(),
                FileVfsEntry {
                    relative_path: rel_path,
                    blob_digest: BlobDigest::new(&digest_str),
                    size_bytes,
                    mode: 0o644,
                    is_symlink: false,
                    symlink_target: None,
                    is_untracked,
                    requires_approval,
                    last_change_sequence: 0,
                },
            );
        }

        // 2. Replay committed ChangeBlobs in sequence order
        let mut change_stmt = conn.prepare(
            "SELECT sequence, change_type, original_path, resolved_path, project_relative_path,
                    before_blob, after_blob, patch_blob, before_metadata_json, after_metadata_json
             FROM change_blobs WHERE batch_id = ?1 ORDER BY sequence ASC",
        )?;

        let change_rows = change_stmt.query_map(rusqlite::params![batch_id.to_string()], |r| {
            Ok((
                r.get::<_, i64>(0)? as u64,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, Option<String>>(8)?,
                r.get::<_, Option<String>>(9)?,
            ))
        })?;

        let mut current_seq = 0;
        for row in change_rows {
            let (
                seq,
                change_type_str,
                orig_str,
                _resolved_str,
                proj_rel_str,
                _before_blob,
                after_blob,
                _patch_blob,
                _before_meta,
                after_meta,
            ) = row?;

            current_seq = seq;
            let orig_path = PathBuf::from(&orig_str);
            let target_path = PathBuf::from(&proj_rel_str);

            let meta: Option<FileMetadata> = after_meta
                .as_deref()
                .and_then(|m| serde_json::from_str(m).ok());
            let mode = meta.as_ref().map(|m| m.mode).unwrap_or(0o644);
            let is_symlink = meta.as_ref().map(|m| m.is_symlink).unwrap_or(false);
            let symlink_target = meta.as_ref().and_then(|m| m.symlink_target.clone());

            match change_type_str.as_str() {
                "Create" | "Replace" | "ApplyPatch" => {
                    let digest = BlobDigest::new(&after_blob.unwrap_or_default());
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
                            last_change_sequence: seq,
                        },
                    );
                }
                "Delete" => {
                    files.retain(|k, _| k != &orig_path && k != &target_path);
                }
                "Rename" => {
                    // Remove from original path (handling case-only renames)
                    files.retain(|k, _| k != &orig_path);
                    let digest = BlobDigest::new(&after_blob.unwrap_or_default());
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
                            last_change_sequence: seq,
                        },
                    );
                }
                "ChangeMode" => {
                    if let Some(entry) = files.get_mut(&orig_path) {
                        entry.mode = mode;
                        entry.last_change_sequence = seq;
                    }
                }
                "ChangeSymlink" => {
                    if let Some(entry) = files.get_mut(&orig_path) {
                        entry.is_symlink = true;
                        entry.symlink_target = symlink_target;
                        entry.last_change_sequence = seq;
                    }
                }
                _ => {}
            }
        }

        Ok(Self {
            project_id,
            workspace_id,
            batch_id,
            base_commit_hash,
            files,
            current_head_sequence: head_rev.max(current_seq),
        })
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
