use crate::file_tools::{
    ReadFileRequest, ReadFileResponse, VersionToken, WriteAction, WriteFileItem, is_binary_content,
    slice_content,
};
use crate::vfs::{
    BatchVfs, FileVfsEntry, VfsError, normalize_relative_path, path_equals_case_aware,
};
use content_store::{BlobStore, CrossStoreCoordinator, EncryptedEnvelope, PreparedMutation};
use domain::{ChangeBlob, ChangeBlobId, ChangeType, FileMetadata, OperationId};
use state_store::StateStoreWriter;
use std::sync::Arc;
use time::OffsetDateTime;

/// Orchestrates atomic multi-file mutations and advances the batch head revision (Spec §11, KTD4).
pub struct BatchHeadCommitter {
    blob_store: Arc<BlobStore>,
    state_store: Arc<StateStoreWriter>,
    encryption_key: Vec<u8>,
    text_policy: Option<Arc<text_policy::TextPolicyEngine>>,
}

impl BatchHeadCommitter {
    pub fn new(
        blob_store: Arc<BlobStore>,
        state_store: Arc<StateStoreWriter>,
        encryption_key: Vec<u8>,
    ) -> Self {
        Self {
            blob_store,
            state_store,
            encryption_key,
            text_policy: None,
        }
    }

    pub fn with_text_policy(mut self, text_policy: Arc<text_policy::TextPolicyEngine>) -> Self {
        self.text_policy = Some(text_policy);
        self
    }

    /// Reads a file from the virtual filesystem overlay, falling back lazily to the batch's
    /// immutable `base_commit_hash` via `ConstrainedGitRunner` for clean tracked files (ADR 0002).
    pub fn read_file(
        &self,
        vfs: &BatchVfs,
        request: ReadFileRequest,
    ) -> Result<ReadFileResponse, VfsError> {
        let normalized = normalize_relative_path(&request.path)?;
        if let Some(entry) = vfs.get_file(&normalized) {
            let plaintext = self.blob_store.get_blob(
                vfs.project_id(),
                &self.encryption_key,
                &entry.blob_digest,
            )?;

            let is_binary = is_binary_content(&plaintext);
            let (content, total_lines, truncated) = slice_content(
                &plaintext,
                request.byte_range,
                request.line_range,
                request.max_bytes,
            );

            return Ok(ReadFileResponse {
                path: entry.relative_path.clone(),
                version_token: VersionToken::from_digest(&entry.blob_digest),
                content,
                is_binary,
                is_symlink: entry.is_symlink,
                symlink_target: entry.symlink_target.clone(),
                mode: entry.mode,
                size_bytes: entry.size_bytes,
                total_lines,
                truncated,
            });
        }

        if let Some((plaintext, version_token, mode)) = vfs.read_lazy_git_baseline(&normalized)? {
            let is_binary = is_binary_content(&plaintext);
            let size_bytes = plaintext.len() as u64;
            let (content, total_lines, truncated) = slice_content(
                &plaintext,
                request.byte_range,
                request.line_range,
                request.max_bytes,
            );
            return Ok(ReadFileResponse {
                path: normalized,
                version_token,
                content,
                is_binary,
                is_symlink: false,
                symlink_target: None,
                mode,
                size_bytes,
                total_lines,
                truncated,
            });
        }

        Err(VfsError::FileNotFound(normalized))
    }

    /// Executes an atomic multi-file mutation against the batch head (unfenced convenience wrapper).
    pub fn commit_batch_writes(
        &self,
        vfs: &mut BatchVfs,
        operation_id: OperationId,
        attempt_id: Option<domain::AttemptId>,
        items: &[WriteFileItem],
    ) -> Result<Vec<ChangeBlobId>, VfsError> {
        self.commit_batch_writes_fenced(vfs, operation_id, attempt_id, items, None)
    }

    /// Executes an atomic multi-file mutation against the batch head with optional
    /// `claim_generation` worker fencing and Lazy Git Baseline Fallback for clean tracked files.
    pub fn commit_batch_writes_fenced(
        &self,
        vfs: &mut BatchVfs,
        operation_id: OperationId,
        attempt_id: Option<domain::AttemptId>,
        items: &[WriteFileItem],
        expected_generation: Option<u64>,
    ) -> Result<Vec<ChangeBlobId>, VfsError> {
        if items.is_empty() {
            return Ok(Vec::new());
        }

        let mut prepared_mutations = Vec::with_capacity(items.len());
        let parent_rev = vfs.current_head_sequence();
        let mut next_seq = parent_rev;
        let mut sim_files = vfs.files.clone();
        let mut sim_deleted = vfs.deleted_paths.clone();

        for item in items {
            next_seq += 1;
            let norm_path = normalize_relative_path(&item.path)?;

            // 1. Check optimistic concurrency on the source path (overlay -> lazy Git baseline -> nonexistent)
            let existing_entry = sim_files.get(&norm_path).cloned();
            let lazy_baseline = if existing_entry.is_none()
                && !sim_deleted
                    .iter()
                    .any(|p| path_equals_case_aware(p, &norm_path))
            {
                vfs.read_lazy_git_baseline(&norm_path)?
            } else {
                None
            };

            let current_token = if let Some(ref e) = existing_entry {
                VersionToken::from_digest(&e.blob_digest)
            } else if let Some((_, ref tok, _)) = lazy_baseline {
                tok.clone()
            } else {
                VersionToken::nonexistent()
            };

            if item.expected_before_token != current_token {
                return Err(VfsError::OptimisticConcurrencyError {
                    path: norm_path,
                    expected: item.expected_before_token.as_str().to_string(),
                    actual: current_token.as_str().to_string(),
                });
            }

            // 2. Fetch before content if existing (either from blob store or lazy Git baseline)
            let (before_bytes, before_digest, before_metadata, effective_existing) =
                if let Some(ref e) = existing_entry {
                    let pt = self.blob_store.get_blob(
                        vfs.project_id(),
                        &self.encryption_key,
                        &e.blob_digest,
                    )?;
                    let meta = FileMetadata {
                        mode: e.mode,
                        is_symlink: e.is_symlink,
                        symlink_target: e.symlink_target.clone(),
                        size_bytes: e.size_bytes,
                    };
                    (
                        Some(pt),
                        Some(e.blob_digest.clone()),
                        Some(meta),
                        Some(e.clone()),
                    )
                } else if let Some((git_bytes, _, git_mode)) = lazy_baseline {
                    let size = git_bytes.len() as u64;
                    let meta = FileMetadata {
                        mode: git_mode,
                        is_symlink: false,
                        symlink_target: None,
                        size_bytes: size,
                    };
                    let synthetic_entry = FileVfsEntry {
                        relative_path: norm_path.clone(),
                        blob_digest: domain::BlobDigest::new(""),
                        size_bytes: size,
                        mode: git_mode,
                        is_symlink: false,
                        symlink_target: None,
                        is_untracked: false,
                        requires_approval: false,
                        last_change_sequence: 0,
                    };
                    // Leave before_digest = None; CrossStoreCoordinator encrypts before_bytes
                    // and binds the real blob digest into ChangeBlob.before_blob atomically.
                    (Some(git_bytes), None, Some(meta), Some(synthetic_entry))
                } else {
                    (None, None, None, None)
                };
            let existing_entry = effective_existing;

            // 3. Process action and derive after-bytes / patch-bytes
            match &item.action {
                WriteAction::Create { content, mode } => {
                    if existing_entry.is_some() {
                        return Err(VfsError::FileAlreadyExists(norm_path));
                    }
                    let (effective_bytes, format_source) =
                        if let Some(ref policy) = self.text_policy {
                            let dec = policy.resolve(&norm_path, content, None)?;
                            let bytes = policy.apply_format(&dec, content, true)?;
                            (bytes, Some(dec.eol_source.as_str().to_string()))
                        } else {
                            (content.clone(), None)
                        };

                    let m = mode.unwrap_or(0o644);
                    let after_meta = FileMetadata {
                        mode: m,
                        is_symlink: false,
                        symlink_target: None,
                        size_bytes: effective_bytes.len() as u64,
                    };

                    let (_after_env, after_digest) = EncryptedEnvelope::encrypt(
                        &self.encryption_key,
                        vfs.project_id(),
                        &effective_bytes,
                        "file",
                    )?;

                    let change = ChangeBlob {
                        change_id: ChangeBlobId::new_v7(),
                        project_id: vfs.project_id(),
                        workspace_id: vfs.workspace_id(),
                        batch_id: vfs.batch_id(),
                        operation_id,
                        attempt_id,
                        parent_revision: parent_rev,
                        sequence: next_seq,
                        change_type: ChangeType::Create,
                        original_path: norm_path.clone(),
                        resolved_path: norm_path.clone(),
                        project_relative_path: norm_path.clone(),
                        before_blob: None,
                        after_blob: Some(after_digest.clone()),
                        patch_blob: None,
                        before_metadata: None,
                        after_metadata: Some(after_meta),
                        format_decision_source: format_source,
                        created_at: OffsetDateTime::now_utc(),
                    };

                    prepared_mutations.push(PreparedMutation {
                        change,
                        key: self.encryption_key.clone(),
                        before_bytes: None,
                        after_bytes: Some(effective_bytes.clone()),
                        patch_bytes: None,
                    });

                    sim_deleted.retain(|p| !path_equals_case_aware(p, &norm_path));
                    sim_files.insert(
                        norm_path.clone(),
                        FileVfsEntry {
                            relative_path: norm_path,
                            blob_digest: after_digest,
                            size_bytes: effective_bytes.len() as u64,
                            mode: m,
                            is_symlink: false,
                            symlink_target: None,
                            is_untracked: false,
                            requires_approval: false,
                            last_change_sequence: next_seq,
                        },
                    );
                }

                WriteAction::Replace { content } => {
                    let _entry = existing_entry
                        .as_ref()
                        .ok_or_else(|| VfsError::FileNotFound(norm_path.clone()))?;

                    let (effective_bytes, format_source) = if let Some(ref policy) =
                        self.text_policy
                    {
                        let dec = policy.resolve(&norm_path, content, before_bytes.as_deref())?;
                        let bytes = policy.apply_format(&dec, content, true)?;
                        (bytes, Some(dec.eol_source.as_str().to_string()))
                    } else {
                        (content.clone(), None)
                    };

                    let m = before_metadata.as_ref().map(|bm| bm.mode).unwrap_or(0o644);
                    let after_meta = FileMetadata {
                        mode: m,
                        is_symlink: false,
                        symlink_target: None,
                        size_bytes: effective_bytes.len() as u64,
                    };

                    let (_after_env, after_digest) = EncryptedEnvelope::encrypt(
                        &self.encryption_key,
                        vfs.project_id(),
                        &effective_bytes,
                        "file",
                    )?;

                    let change = ChangeBlob {
                        change_id: ChangeBlobId::new_v7(),
                        project_id: vfs.project_id(),
                        workspace_id: vfs.workspace_id(),
                        batch_id: vfs.batch_id(),
                        operation_id,
                        attempt_id,
                        parent_revision: parent_rev,
                        sequence: next_seq,
                        change_type: ChangeType::Replace,
                        original_path: norm_path.clone(),
                        resolved_path: norm_path.clone(),
                        project_relative_path: norm_path.clone(),
                        before_blob: before_digest,
                        after_blob: Some(after_digest.clone()),
                        patch_blob: None,
                        before_metadata,
                        after_metadata: Some(after_meta),
                        format_decision_source: format_source,
                        created_at: OffsetDateTime::now_utc(),
                    };

                    prepared_mutations.push(PreparedMutation {
                        change,
                        key: self.encryption_key.clone(),
                        before_bytes,
                        after_bytes: Some(effective_bytes.clone()),
                        patch_bytes: None,
                    });

                    sim_files.insert(
                        norm_path.clone(),
                        FileVfsEntry {
                            relative_path: norm_path,
                            blob_digest: after_digest,
                            size_bytes: effective_bytes.len() as u64,
                            mode: m,
                            is_symlink: false,
                            symlink_target: None,
                            is_untracked: false,
                            requires_approval: false,
                            last_change_sequence: next_seq,
                        },
                    );
                }
                WriteAction::Patch {
                    search_content,
                    replacement,
                } => {
                    let _entry = existing_entry
                        .as_ref()
                        .ok_or_else(|| VfsError::FileNotFound(norm_path.clone()))?;
                    let current_bytes = before_bytes
                        .as_ref()
                        .ok_or_else(|| VfsError::FileNotFound(norm_path.clone()))?;

                    // Count occurrences
                    let mut count = 0;
                    let mut pos = 0;
                    let search_len = search_content.len();
                    if search_len == 0 {
                        return Err(VfsError::PatchNotFound {
                            path: norm_path.clone(),
                        });
                    }
                    while let Some(found_idx) = current_bytes[pos..]
                        .windows(search_len)
                        .position(|w| w == search_content.as_slice())
                    {
                        count += 1;
                        pos += found_idx + search_len;
                    }

                    if count == 0 {
                        return Err(VfsError::PatchNotFound {
                            path: norm_path.clone(),
                        });
                    }
                    if count > 1 {
                        return Err(VfsError::AmbiguousPatch {
                            path: norm_path.clone(),
                            count,
                        });
                    }

                    // Replace exact match
                    let match_idx = current_bytes
                        .windows(search_len)
                        .position(|w| w == search_content.as_slice())
                        .unwrap();
                    let mut new_bytes =
                        Vec::with_capacity(current_bytes.len() - search_len + replacement.len());
                    new_bytes.extend_from_slice(&current_bytes[..match_idx]);
                    new_bytes.extend_from_slice(replacement);
                    new_bytes.extend_from_slice(&current_bytes[match_idx + search_len..]);

                    let (effective_bytes, format_source) =
                        if let Some(ref policy) = self.text_policy {
                            let dec =
                                policy.resolve(&norm_path, &new_bytes, before_bytes.as_deref())?;
                            let bytes = policy.apply_format(&dec, &new_bytes, false)?;
                            (bytes, Some(dec.eol_source.as_str().to_string()))
                        } else {
                            (new_bytes, None)
                        };

                    let m = before_metadata.as_ref().map(|bm| bm.mode).unwrap_or(0o644);
                    let after_meta = FileMetadata {
                        mode: m,
                        is_symlink: false,
                        symlink_target: None,
                        size_bytes: effective_bytes.len() as u64,
                    };

                    let (_after_env, after_digest) = EncryptedEnvelope::encrypt(
                        &self.encryption_key,
                        vfs.project_id(),
                        &effective_bytes,
                        "file",
                    )?;

                    // Prepare patch artifact payload
                    let patch_payload = serde_json::json!({
                        "search": hex::encode(search_content),
                        "replacement": hex::encode(replacement),
                    })
                    .to_string()
                    .into_bytes();
                    let (_patch_env, patch_digest) = EncryptedEnvelope::encrypt(
                        &self.encryption_key,
                        vfs.project_id(),
                        &patch_payload,
                        "patch",
                    )?;

                    let change = ChangeBlob {
                        change_id: ChangeBlobId::new_v7(),
                        project_id: vfs.project_id(),
                        workspace_id: vfs.workspace_id(),
                        batch_id: vfs.batch_id(),
                        operation_id,
                        attempt_id,
                        parent_revision: parent_rev,
                        sequence: next_seq,
                        change_type: ChangeType::ApplyPatch,
                        original_path: norm_path.clone(),
                        resolved_path: norm_path.clone(),
                        project_relative_path: norm_path.clone(),
                        before_blob: before_digest,
                        after_blob: Some(after_digest.clone()),
                        patch_blob: Some(patch_digest),
                        before_metadata,
                        after_metadata: Some(after_meta),
                        format_decision_source: format_source,
                        created_at: OffsetDateTime::now_utc(),
                    };
                    prepared_mutations.push(PreparedMutation {
                        change,
                        key: self.encryption_key.clone(),
                        before_bytes,
                        after_bytes: Some(effective_bytes.clone()),
                        patch_bytes: Some(patch_payload),
                    });

                    sim_files.insert(
                        norm_path.clone(),
                        FileVfsEntry {
                            relative_path: norm_path,
                            blob_digest: after_digest,
                            size_bytes: effective_bytes.len() as u64,
                            mode: m,
                            is_symlink: false,
                            symlink_target: None,
                            is_untracked: false,
                            requires_approval: false,
                            last_change_sequence: next_seq,
                        },
                    );
                }
                WriteAction::Delete => {
                    let _entry = existing_entry
                        .as_ref()
                        .ok_or_else(|| VfsError::FileNotFound(norm_path.clone()))?;

                    let change = ChangeBlob {
                        change_id: ChangeBlobId::new_v7(),
                        project_id: vfs.project_id(),
                        workspace_id: vfs.workspace_id(),
                        batch_id: vfs.batch_id(),
                        operation_id,
                        attempt_id,
                        parent_revision: parent_rev,
                        sequence: next_seq,
                        change_type: ChangeType::Delete,
                        original_path: norm_path.clone(),
                        resolved_path: norm_path.clone(),
                        project_relative_path: norm_path.clone(),
                        before_blob: before_digest,
                        after_blob: None,
                        patch_blob: None,
                        before_metadata,
                        after_metadata: None,
                        format_decision_source: None,
                        created_at: OffsetDateTime::now_utc(),
                    };

                    prepared_mutations.push(PreparedMutation {
                        change,
                        key: self.encryption_key.clone(),
                        before_bytes,
                        after_bytes: None,
                        patch_bytes: None,
                    });

                    sim_files.retain(|k, _| k != &norm_path);
                    sim_deleted.insert(norm_path);
                }

                WriteAction::Rename {
                    new_path,
                    expected_target_token,
                } => {
                    let entry = existing_entry
                        .as_ref()
                        .ok_or_else(|| VfsError::FileNotFound(norm_path.clone()))?;
                    let target_norm = normalize_relative_path(new_path)?;

                    // Check target path optimistic concurrency token
                    let target_entry = sim_files.get(&target_norm).cloned();
                    let current_target_token = match &target_entry {
                        Some(e) => VersionToken::from_digest(&e.blob_digest),
                        None => VersionToken::nonexistent(),
                    };

                    // Note: If renaming case-only (e.g. foo.txt -> Foo.txt), target equals source path in case-insensitive comparison
                    let is_case_only_rename = path_equals_case_aware(&norm_path, &target_norm)
                        && norm_path != target_norm;

                    if !is_case_only_rename && expected_target_token != &current_target_token {
                        return Err(VfsError::OptimisticConcurrencyError {
                            path: target_norm.clone(),
                            expected: expected_target_token.as_str().to_string(),
                            actual: current_target_token.as_str().to_string(),
                        });
                    }

                    let content_bytes = before_bytes
                        .as_ref()
                        .ok_or_else(|| VfsError::FileNotFound(norm_path.clone()))?;

                    let after_meta = FileMetadata {
                        mode: entry.mode,
                        is_symlink: entry.is_symlink,
                        symlink_target: entry.symlink_target.clone(),
                        size_bytes: entry.size_bytes,
                    };

                    let change = ChangeBlob {
                        change_id: ChangeBlobId::new_v7(),
                        project_id: vfs.project_id(),
                        workspace_id: vfs.workspace_id(),
                        batch_id: vfs.batch_id(),
                        operation_id,
                        attempt_id,
                        parent_revision: parent_rev,
                        sequence: next_seq,
                        change_type: ChangeType::Rename,
                        original_path: norm_path.clone(),
                        resolved_path: target_norm.clone(),
                        project_relative_path: target_norm.clone(),
                        before_blob: before_digest.clone(),
                        after_blob: before_digest.clone(),
                        patch_blob: None,
                        before_metadata,
                        after_metadata: Some(after_meta),
                        format_decision_source: None,
                        created_at: OffsetDateTime::now_utc(),
                    };

                    prepared_mutations.push(PreparedMutation {
                        change,
                        key: self.encryption_key.clone(),
                        before_bytes: None,
                        after_bytes: Some(content_bytes.clone()),
                        patch_bytes: None,
                    });

                    sim_files.retain(|k, _| k != &norm_path);
                    sim_files.insert(
                        target_norm.clone(),
                        FileVfsEntry {
                            relative_path: target_norm,
                            blob_digest: entry.blob_digest.clone(),
                            size_bytes: entry.size_bytes,
                            mode: entry.mode,
                            is_symlink: entry.is_symlink,
                            symlink_target: entry.symlink_target.clone(),
                            is_untracked: false,
                            requires_approval: false,
                            last_change_sequence: next_seq,
                        },
                    );
                }

                WriteAction::ChangeMode { new_mode } => {
                    let entry = existing_entry
                        .as_ref()
                        .ok_or_else(|| VfsError::FileNotFound(norm_path.clone()))?;
                    let after_meta = FileMetadata {
                        mode: *new_mode,
                        is_symlink: entry.is_symlink,
                        symlink_target: entry.symlink_target.clone(),
                        size_bytes: entry.size_bytes,
                    };

                    let content_bytes = before_bytes
                        .as_ref()
                        .ok_or_else(|| VfsError::FileNotFound(norm_path.clone()))?;

                    let change = ChangeBlob {
                        change_id: ChangeBlobId::new_v7(),
                        project_id: vfs.project_id(),
                        workspace_id: vfs.workspace_id(),
                        batch_id: vfs.batch_id(),
                        operation_id,
                        attempt_id,
                        parent_revision: parent_rev,
                        sequence: next_seq,
                        change_type: ChangeType::ChangeMode,
                        original_path: norm_path.clone(),
                        resolved_path: norm_path.clone(),
                        project_relative_path: norm_path.clone(),
                        before_blob: before_digest.clone(),
                        after_blob: before_digest.clone(),
                        patch_blob: None,
                        before_metadata,
                        after_metadata: Some(after_meta),
                        format_decision_source: None,
                        created_at: OffsetDateTime::now_utc(),
                    };

                    prepared_mutations.push(PreparedMutation {
                        change,
                        key: self.encryption_key.clone(),
                        before_bytes: None,
                        after_bytes: Some(content_bytes.clone()),
                        patch_bytes: None,
                    });

                    if let Some(e) = sim_files.get_mut(&norm_path) {
                        e.mode = *new_mode;
                        e.last_change_sequence = next_seq;
                    }
                }

                WriteAction::ChangeSymlink { new_target } => {
                    let entry = existing_entry
                        .as_ref()
                        .ok_or_else(|| VfsError::FileNotFound(norm_path.clone()))?;
                    let after_meta = FileMetadata {
                        mode: entry.mode,
                        is_symlink: true,
                        symlink_target: Some(new_target.clone()),
                        size_bytes: new_target.len() as u64,
                    };

                    let symlink_bytes = new_target.as_bytes().to_vec();
                    let (_after_env, after_digest) = EncryptedEnvelope::encrypt(
                        &self.encryption_key,
                        vfs.project_id(),
                        &symlink_bytes,
                        "symlink",
                    )?;

                    let change = ChangeBlob {
                        change_id: ChangeBlobId::new_v7(),
                        project_id: vfs.project_id(),
                        workspace_id: vfs.workspace_id(),
                        batch_id: vfs.batch_id(),
                        operation_id,
                        attempt_id,
                        parent_revision: parent_rev,
                        sequence: next_seq,
                        change_type: ChangeType::ChangeSymlink,
                        original_path: norm_path.clone(),
                        resolved_path: norm_path.clone(),
                        project_relative_path: norm_path.clone(),
                        before_blob: before_digest.clone(),
                        after_blob: Some(after_digest.clone()),
                        patch_blob: None,
                        before_metadata,
                        after_metadata: Some(after_meta),
                        format_decision_source: None,
                        created_at: OffsetDateTime::now_utc(),
                    };

                    prepared_mutations.push(PreparedMutation {
                        change,
                        key: self.encryption_key.clone(),
                        before_bytes,
                        after_bytes: Some(symlink_bytes),
                        patch_bytes: None,
                    });
                    if let Some(e) = sim_files.get_mut(&norm_path) {
                        e.blob_digest = after_digest;
                        e.size_bytes = new_target.len() as u64;
                        e.is_symlink = true;
                        e.symlink_target = Some(new_target.clone());
                        e.last_change_sequence = next_seq;
                    }
                }
            }
        }

        // 4. Atomically commit all prepared mutations through CrossStoreCoordinator (with optional fencing)
        let coordinator =
            CrossStoreCoordinator::new(self.blob_store.clone(), self.state_store.clone());

        let committed = coordinator.commit_prepared_mutations_fenced(
            vfs.batch_id(),
            operation_id,
            Some(parent_rev),
            &prepared_mutations,
            expected_generation,
        )?;
        // Advance in-memory VFS view to reflect committed batch-head state
        vfs.files = sim_files;
        vfs.deleted_paths = sim_deleted;
        vfs.current_head_sequence = next_seq;

        Ok(committed)
    }
}
