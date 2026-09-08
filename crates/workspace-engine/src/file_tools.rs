use domain::BlobDigest;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Optimistic concurrency token (content hash or missing sentinel) for batch reads/writes.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct VersionToken(pub String);

impl VersionToken {
    pub const NONEXISTENT: &'static str = "nonexistent";

    pub fn nonexistent() -> Self {
        Self(Self::NONEXISTENT.to_string())
    }

    pub fn from_digest(digest: &BlobDigest) -> Self {
        Self(digest.as_str().to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_nonexistent(&self) -> bool {
        self.0 == Self::NONEXISTENT
    }
}

/// Request payload for reading a file from the batch VFS view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadFileRequest {
    pub path: PathBuf,
    /// Byte range: optional start and end (inclusive start, exclusive end).
    pub byte_range: Option<(u64, u64)>,
    /// Line range: optional 1-indexed start and end (inclusive).
    pub line_range: Option<(usize, usize)>,
    /// Maximum bytes to return in one read page.
    pub max_bytes: Option<usize>,
}

impl ReadFileRequest {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            byte_range: None,
            line_range: None,
            max_bytes: None,
        }
    }

    pub fn with_byte_range(mut self, start: u64, end: u64) -> Self {
        self.byte_range = Some((start, end));
        self
    }

    pub fn with_line_range(mut self, start: usize, end: usize) -> Self {
        self.line_range = Some((start, end));
        self
    }

    pub fn with_max_bytes(mut self, max: usize) -> Self {
        self.max_bytes = Some(max);
        self
    }
}

/// Response payload from read_file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadFileResponse {
    pub path: PathBuf,
    pub version_token: VersionToken,
    pub content: Vec<u8>,
    pub is_binary: bool,
    pub is_symlink: bool,
    pub symlink_target: Option<String>,
    pub mode: u32,
    pub size_bytes: u64,
    pub total_lines: Option<usize>,
    pub truncated: bool,
}

/// Discriminated action for write_file operations (Spec §11.2, T0006).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteAction {
    /// Create a new file that must not currently exist.
    Create {
        content: Vec<u8>,
        mode: Option<u32>,
    },
    /// Replace the entire content of an existing file.
    Replace {
        content: Vec<u8>,
    },
    /// Apply patch: search for unique `search_content` and replace with `replacement`.
    Patch {
        search_content: Vec<u8>,
        replacement: Vec<u8>,
    },
    /// Delete an existing file.
    Delete,
    /// Rename an existing file (supporting case-only rename on Windows / case-insensitive filesystems).
    Rename {
        new_path: PathBuf,
        /// Expected token for target path (usually VersionToken::nonexistent()).
        expected_target_token: VersionToken,
    },
    /// Change Unix mode / permissions.
    ChangeMode {
        new_mode: u32,
    },
    /// Change symlink target.
    ChangeSymlink {
        new_target: String,
    },
}

/// Request for a single file mutation in write_file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteFileItem {
    pub path: PathBuf,
    pub expected_before_token: VersionToken,
    pub action: WriteAction,
}

impl WriteFileItem {
    pub fn new(path: impl Into<PathBuf>, expected_before_token: VersionToken, action: WriteAction) -> Self {
        Self {
            path: path.into(),
            expected_before_token,
            action,
        }
    }
}

/// Helper to detect if a buffer is binary (contains null byte).
pub fn is_binary_content(bytes: &[u8]) -> bool {
    bytes.iter().take(8192).any(|&b| b == 0)
}

/// Slices content by byte range or line range.
pub fn slice_content(
    bytes: &[u8],
    byte_range: Option<(u64, u64)>,
    line_range: Option<(usize, usize)>,
    max_bytes: Option<usize>,
) -> (Vec<u8>, Option<usize>, bool) {
    if let Some((start, end)) = byte_range {
        let len = bytes.len() as u64;
        let s = start.min(len) as usize;
        let e = end.min(len) as usize;
        let sliced = if s <= e { &bytes[s..e] } else { &[] };
        let (res, truncated) = apply_max_bytes(sliced, max_bytes);
        return (res, None, truncated);
    }

    if let Some((line_start, line_end)) = line_range {
        let lines: Vec<&[u8]> = bytes.split_inclusive(|&b| b == b'\n').collect();
        let total = lines.len();
        let s = if line_start > 0 { line_start - 1 } else { 0 };
        let e = line_end.min(total);
        let mut combined = Vec::new();
        if s < total && s <= e {
            for line in &lines[s..e] {
                combined.extend_from_slice(line);
            }
        }
        let (res, truncated) = apply_max_bytes(&combined, max_bytes);
        return (res, Some(total), truncated);
    }

    let is_bin = is_binary_content(bytes);
    let total_lines = if !is_bin {
        Some(bytes.split_inclusive(|&b| b == b'\n').count())
    } else {
        None
    };

    let (res, truncated) = apply_max_bytes(bytes, max_bytes);
    (res, total_lines, truncated)
}

fn apply_max_bytes(bytes: &[u8], max_bytes: Option<usize>) -> (Vec<u8>, bool) {
    if let Some(limit) = max_bytes {
        if bytes.len() > limit {
            return (bytes[..limit].to_vec(), true);
        }
    }
    (bytes.to_vec(), false)
}
