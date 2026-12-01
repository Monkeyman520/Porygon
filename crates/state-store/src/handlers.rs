use crate::actor::StateStoreError;
use crate::audit::{GENESIS_HASH, compute_event_hash};
use crate::schema::{AdmissionRequest, ProjectRegistrationRequest};
use domain::{
    AuditEventId, BatchId, BatchState, ClaimGeneration, OperationId, OperationState, ProjectId,
    WorkspaceId,
};
use rusqlite::{Connection, params};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

fn current_timestamp_rfc3339() -> String {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_default()
}

pub fn register_project(
    conn: &mut Connection,
    project_id: ProjectId,
    name: &str,
) -> Result<(), StateStoreError> {
    let now = current_timestamp_rfc3339();
    conn.execute(
        "INSERT INTO projects (project_id, name, created_at) VALUES (?1, ?2, ?3)",
        params![project_id.to_string(), name, now],
    )?;
    Ok(())
}

pub fn register_workspace(
    conn: &mut Connection,
    workspace_id: WorkspaceId,
    project_id: ProjectId,
    canonical_root: &str,
    volume_id: &str,
    security_grade: &str,
) -> Result<(), StateStoreError> {
    let now = current_timestamp_rfc3339();
    conn.execute(
        "INSERT INTO workspaces (workspace_id, project_id, canonical_root, volume_id, security_grade, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            workspace_id.to_string(),
            project_id.to_string(),
            canonical_root,
            volume_id,
            security_grade,
            now
        ],
    )?;
    Ok(())
}

pub fn register_project_and_workspace(
    conn: &mut Connection,
    request: &ProjectRegistrationRequest,
) -> Result<(), StateStoreError> {
    let tx = conn.transaction()?;
    let now = current_timestamp_rfc3339();

    tx.execute(
        "INSERT INTO projects (project_id, name, created_at) VALUES (?1, ?2, ?3)",
        params![request.project_id.to_string(), request.project_name, now],
    )?;

    tx.execute(
        "INSERT INTO workspaces (workspace_id, project_id, canonical_root, volume_id, security_grade, git_commit_hash, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            request.workspace_id.to_string(),
            request.project_id.to_string(),
            request.canonical_root,
            request.volume_id,
            request.security_grade,
            request.git_commit,
            now
        ],
    )?;

    tx.commit()?;
    Ok(())
}

pub fn create_batch(
    conn: &mut Connection,
    batch_id: BatchId,
    workspace_id: WorkspaceId,
    project_id: ProjectId,
    base_commit_hash: Option<&str>,
) -> Result<(), StateStoreError> {
    let now = current_timestamp_rfc3339();
    conn.execute(
        "INSERT INTO batches (batch_id, workspace_id, project_id, state, base_commit_hash, created_at, updated_at)
         VALUES (?1, ?2, ?3, 'OPEN', ?4, ?5, ?6)",
        params![
            batch_id.to_string(),
            workspace_id.to_string(),
            project_id.to_string(),
            base_commit_hash,
            now,
            now
        ],
    )?;
    Ok(())
}

pub fn update_batch_state(
    conn: &mut Connection,
    batch_id: BatchId,
    new_state: BatchState,
) -> Result<(), StateStoreError> {
    let now = current_timestamp_rfc3339();
    conn.execute(
        "UPDATE batches SET state = ?1, updated_at = ?2 WHERE batch_id = ?3",
        params![new_state.as_db_str(), now, batch_id.to_string()],
    )?;
    Ok(())
}

pub fn admit_operation(
    conn: &mut Connection,
    request: &AdmissionRequest,
) -> Result<(OperationId, OperationState), StateStoreError> {
    let mut stmt = conn.prepare(
        "SELECT operation_id, request_digest, state FROM operations
         WHERE principal = ?1 AND capability_audience = ?2 AND project_id = ?3 AND client_request_id = ?4",
    )?;
    let existing = stmt.query_row(
        params![
            request.principal,
            request.capability_audience,
            request.project_id.to_string(),
            request.client_request_id.as_str()
        ],
        |row| {
            let op_str: String = row.get(0)?;
            let digest: String = row.get(1)?;
            let state_str: String = row.get(2)?;
            Ok((op_str, digest, state_str))
        },
    );

    match existing {
        Ok((existing_op_id, existing_digest, existing_state)) => {
            if existing_digest == request.request_digest {
                let op_uuid = uuid::Uuid::parse_str(&existing_op_id).map_err(|e| {
                    rusqlite::Error::FromSqlConversionFailure(
                        0,
                        rusqlite::types::Type::Text,
                        Box::new(e),
                    )
                })?;
                let op_id = OperationId::from_uuid(op_uuid);
                let state = domain::OperationState::from_db_str(&existing_state)
                    .unwrap_or(OperationState::Unknown);
                Ok((op_id, state))
            } else {
                Err(StateStoreError::DuplicateRequestConflict)
            }
        }
        Err(rusqlite::Error::QueryReturnedNoRows) => {
            let mut check_stmt = conn.prepare("SELECT 1 FROM projects WHERE project_id = ?1")?;
            let project_exists = check_stmt.exists(params![request.project_id.to_string()])?;
            if !project_exists {
                return Err(StateStoreError::ProjectNotFound(request.project_id));
            }

            let now = current_timestamp_rfc3339();
            let initial_state = request.initial_state;
            conn.execute(
                "INSERT INTO operations (
                    operation_id, project_id, workspace_id, batch_id,
                    client_request_id, principal, capability_audience,
                    request_digest, method, payload_json, state, claim_generation, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 0, ?12, ?13)",
                params![
                    request.operation_id.to_string(),
                    request.project_id.to_string(),
                    request.workspace_id.map(|w| w.to_string()),
                    request.batch_id.map(|b| b.to_string()),
                    request.client_request_id.as_str(),
                    request.principal,
                    request.capability_audience,
                    request.request_digest,
                    request.method,
                    request.payload_json,
                    initial_state.as_db_str(),
                    now,
                    now
                ],
            )?;
            Ok((request.operation_id, initial_state))
        }
        Err(e) => Err(StateStoreError::Sqlite(e)),
    }
}

pub fn claim_operation(
    conn: &mut Connection,
    operation_id: OperationId,
    lease_seconds: u64,
) -> Result<ClaimGeneration, StateStoreError> {
    // Single-statement CAS: only succeed if the generation still matches what we read.
    let mut stmt =
        conn.prepare("SELECT claim_generation, state FROM operations WHERE operation_id = ?1")?;
    let (current_gen, _state): (u64, String) = stmt
        .query_row(params![operation_id.to_string()], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .map_err(|_| StateStoreError::OperationNotFound(operation_id.to_string()))?;

    let next_gen = ClaimGeneration::new(current_gen).next();
    let now = OffsetDateTime::now_utc();
    let lease_until = (now + time::Duration::seconds(lease_seconds as i64))
        .format(&Rfc3339)
        .unwrap_or_default();
    let now_str = now.format(&Rfc3339).unwrap_or_default();

    let rows = conn.execute(
        "UPDATE operations SET state = 'CLAIMED', claim_generation = ?1, worker_lease_until = ?2, updated_at = ?3
         WHERE operation_id = ?4 AND claim_generation = ?5",
        params![
            next_gen.as_u64(),
            lease_until,
            now_str,
            operation_id.to_string(),
            current_gen
        ],
    )?;
    if rows == 0 {
        return Err(StateStoreError::FencingViolation {
            current_gen,
            attempted_gen: next_gen.as_u64(),
        });
    }

    Ok(next_gen)
}

pub fn update_operation_state(
    conn: &mut Connection,
    operation_id: OperationId,
    expected_generation: ClaimGeneration,
    new_state: OperationState,
    result_json: Option<&str>,
    error_json: Option<&str>,
) -> Result<(), StateStoreError> {
    let mut stmt =
        conn.prepare("SELECT claim_generation FROM operations WHERE operation_id = ?1")?;
    let current_gen: u64 = stmt
        .query_row(params![operation_id.to_string()], |row| row.get(0))
        .map_err(|_| StateStoreError::OperationNotFound(operation_id.to_string()))?;

    if current_gen != expected_generation.as_u64() {
        return Err(StateStoreError::FencingViolation {
            current_gen,
            attempted_gen: expected_generation.as_u64(),
        });
    }

    let now = current_timestamp_rfc3339();
    let state_str = new_state.as_db_str();
    conn.execute(
        "UPDATE operations SET state = ?1, result_json = ?2, error_json = ?3, updated_at = ?4
         WHERE operation_id = ?5 AND claim_generation = ?6",
        params![
            state_str,
            result_json,
            error_json,
            now,
            operation_id.to_string(),
            expected_generation.as_u64()
        ],
    )?;

    Ok(())
}

pub fn append_audit_event(
    conn: &mut Connection,
    hmac_key: &[u8],
    operation_id: Option<OperationId>,
    batch_id: Option<BatchId>,
    event_type: &str,
    payload_json: &str,
) -> Result<AuditEventId, StateStoreError> {
    let mut stmt =
        conn.prepare("SELECT sequence, hash FROM audit_events ORDER BY sequence DESC LIMIT 1")?;
    let last = stmt
        .query_row([], |row| {
            Ok((row.get::<_, u64>(0)?, row.get::<_, String>(1)?))
        })
        .ok();

    let (seq, prev_hash) = match last {
        Some((s, h)) => (s + 1, h),
        None => (1, GENESIS_HASH.to_string()),
    };

    let hash = compute_event_hash(hmac_key, &prev_hash, seq, event_type, payload_json);
    let event_id = AuditEventId::new_v7();
    let now = current_timestamp_rfc3339();

    conn.execute(
        "INSERT INTO audit_events (
            event_id, sequence, operation_id, batch_id, event_type, payload_json, prev_hash, hash, created_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            event_id.to_string(),
            seq,
            operation_id.map(|o| o.to_string()),
            batch_id.map(|b| b.to_string()),
            event_type,
            payload_json,
            prev_hash,
            hash,
            now
        ],
    )?;

    Ok(event_id)
}

pub fn verify_audit_integrity(
    conn: &mut Connection,
    hmac_key: &[u8],
) -> Result<u64, StateStoreError> {
    let mut stmt = conn.prepare(
        "SELECT sequence, event_type, payload_json, prev_hash, hash FROM audit_events ORDER BY sequence ASC",
    )?;
    let mut rows = stmt.query([])?;
    let mut count = 0u64;
    let mut expected_prev = GENESIS_HASH.to_string();

    while let Some(row) = rows.next()? {
        let seq: u64 = row.get(0)?;
        let event_type: String = row.get(1)?;
        let payload_json: String = row.get(2)?;
        let prev_hash: String = row.get(3)?;
        let hash: String = row.get(4)?;

        if prev_hash != expected_prev {
            return Err(StateStoreError::AuditIntegrityViolation { sequence: seq });
        }
        let expected_hash =
            compute_event_hash(hmac_key, &prev_hash, seq, &event_type, &payload_json);
        if hash != expected_hash {
            return Err(StateStoreError::AuditIntegrityViolation { sequence: seq });
        }

        expected_prev = hash;
        count += 1;
    }

    Ok(count)
}

pub fn record_blob_reference(
    conn: &mut Connection,
    project_id: ProjectId,
    digest: &str,
    size_bytes: u64,
) -> Result<(), StateStoreError> {
    let now = current_timestamp_rfc3339();
    conn.execute(
        "INSERT OR IGNORE INTO blobs (blob_digest, project_id, size_bytes, created_at)
         VALUES (?1, ?2, ?3, ?4)",
        params![digest, project_id.to_string(), size_bytes, now],
    )?;
    Ok(())
}

pub fn record_mutation_intent(
    conn: &mut Connection,
    intent_id: &str,
    batch_id: BatchId,
    operation_id: OperationId,
    payload_json: &str,
) -> Result<(), StateStoreError> {
    let now = current_timestamp_rfc3339();
    conn.execute(
        "INSERT INTO mutation_intents (intent_id, batch_id, operation_id, state, payload_json, created_at, updated_at)
         VALUES (?1, ?2, ?3, 'PREPARING', ?4, ?5, ?6)",
        params![intent_id, batch_id.to_string(), operation_id.to_string(), payload_json, now, now],
    )?;
    Ok(())
}

pub fn commit_linearized_batch(
    conn: &mut Connection,
    intent_id: Option<&str>,
    expected_parent_revision: Option<u64>,
    blobs: &[(ProjectId, String, u64)],
    changes: &[domain::ChangeBlob],
    expected_generation: Option<(OperationId, u64)>,
) -> Result<(), StateStoreError> {
    let tx = conn.transaction()?;
    let now = current_timestamp_rfc3339();

    // Worker fencing (Spec §8): every durable content commit compares the active generation.
    if let Some((op_id, expected_gen)) = expected_generation {
        let current_gen: u64 = tx.query_row(
            "SELECT claim_generation FROM operations WHERE operation_id = ?1",
            params![op_id.to_string()],
            |r| r.get(0),
        )?;
        if current_gen != expected_gen {
            return Err(StateStoreError::FencingViolation {
                current_gen,
                attempted_gen: expected_gen,
            });
        }
    }

    // If changes are present and expected_parent_revision is specified, perform CAS on batch head_revision
    if let (Some(first_change), Some(expected_rev)) = (changes.first(), expected_parent_revision) {
        let batch_id = first_change.batch_id;
        let current_rev: u64 = tx.query_row(
            "SELECT head_revision FROM batches WHERE batch_id = ?1",
            params![batch_id.to_string()],
            |r| r.get(0),
        )?;

        if current_rev != expected_rev {
            return Err(StateStoreError::HeadRevisionConflict {
                batch_id,
                expected: expected_rev,
                actual: current_rev,
            });
        }

        let max_seq = changes
            .iter()
            .map(|c| c.sequence)
            .max()
            .unwrap_or(expected_rev);
        let rows_updated = tx.execute(
            "UPDATE batches SET head_revision = ?1, updated_at = ?2 WHERE batch_id = ?3 AND head_revision = ?4",
            params![max_seq, now, batch_id.to_string(), expected_rev],
        )?;
        if rows_updated == 0 {
            return Err(StateStoreError::HeadRevisionConflict {
                batch_id,
                expected: expected_rev,
                actual: current_rev,
            });
        }
    }

    if let Some(id) = intent_id {
        tx.execute(
            "UPDATE mutation_intents SET state = 'COMMITTED', updated_at = ?1 WHERE intent_id = ?2",
            params![now, id],
        )?;
    }

    for (project_id, digest, size_bytes) in blobs {
        tx.execute(
            "INSERT OR IGNORE INTO blobs (blob_digest, project_id, size_bytes, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![digest, project_id.to_string(), size_bytes, now],
        )?;
    }

    for change in changes {
        tx.execute(
            "INSERT INTO change_blobs (
                change_id, project_id, workspace_id, batch_id, operation_id, sequence,
                change_type, original_path, resolved_path, project_relative_path,
                before_blob, after_blob, patch_blob, before_metadata_json, after_metadata_json,
                format_decision_source, created_at, parent_revision, attempt_id
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
            params![
                change.change_id.to_string(),
                change.project_id.to_string(),
                change.workspace_id.to_string(),
                change.batch_id.to_string(),
                change.operation_id.to_string(),
                change.sequence,
                format!("{:?}", change.change_type),
                change.original_path.to_string_lossy().to_string(),
                change.resolved_path.to_string_lossy().to_string(),
                change.project_relative_path.to_string_lossy().to_string(),
                change.before_blob.as_ref().map(|b| b.as_str().to_string()),
                change.after_blob.as_ref().map(|b| b.as_str().to_string()),
                change.patch_blob.as_ref().map(|b| b.as_str().to_string()),
                serde_json::to_string(&change.before_metadata).unwrap_or_default(),
                serde_json::to_string(&change.after_metadata).unwrap_or_default(),
                change.format_decision_source,
                now,
                change.parent_revision,
                change.attempt_id.as_ref().map(|a| a.to_string()),
            ],
        )?;
    }

    tx.commit()?;
    Ok(())
}

pub fn create_batch_with_baseline(
    conn: &mut Connection,
    batch_id: BatchId,
    workspace_id: WorkspaceId,
    project_id: ProjectId,
    initial_state: BatchState,
    base_commit_hash: Option<&str>,
    entries: &[(String, String, u64, bool, bool)],
) -> Result<(), StateStoreError> {
    let tx = conn.transaction()?;
    let now = current_timestamp_rfc3339();

    // 1. Atomically insert batch in its evaluated initial state (OPEN or WAITING_APPROVAL)
    tx.execute(
        "INSERT INTO batches (batch_id, workspace_id, project_id, state, base_commit_hash, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            batch_id.to_string(),
            workspace_id.to_string(),
            project_id.to_string(),
            initial_state.as_db_str(),
            base_commit_hash,
            now,
            now
        ],
    )?;

    // 2. Atomically insert all baseline entries in the exact same transaction
    for (rel_path, blob_digest, size_bytes, is_untracked, requires_approval) in entries {
        tx.execute(
            "INSERT INTO baseline_entries 
             (batch_id, project_id, workspace_id, relative_path, blob_digest, size_bytes, is_untracked, requires_approval, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                batch_id.to_string(),
                project_id.to_string(),
                workspace_id.to_string(),
                rel_path,
                blob_digest,
                size_bytes,
                if *is_untracked { 1 } else { 0 },
                if *requires_approval { 1 } else { 0 },
                now
            ],
        )?;
    }

    tx.commit()?;
    Ok(())
}

pub fn advance_database_epoch(conn: &mut Connection, nonce: &str) -> Result<u64, StateStoreError> {
    let now = current_timestamp_rfc3339();
    conn.execute(
        "UPDATE database_epoch SET epoch_counter = epoch_counter + 1, epoch_nonce = ?1, updated_at = ?2 WHERE id = 1",
        params![nonce, now],
    )?;
    let mut stmt = conn.prepare("SELECT epoch_counter FROM database_epoch WHERE id = 1")?;
    let counter: i64 = stmt.query_row([], |r| r.get(0))?;
    Ok(counter as u64)
}

/// Atomically claims the oldest `QUEUED` operation using monotonic `claim_generation` CAS.
pub fn claim_next_queued_operation(
    conn: &mut Connection,
    lease_seconds: u64,
) -> Result<Option<(crate::schema::OperationRecord, ClaimGeneration)>, StateStoreError> {
    let tx = conn.transaction()?;
    let candidate = {
        let mut stmt = tx.prepare(
            "SELECT operation_id, project_id, workspace_id, batch_id, client_request_id,
                    principal, capability_audience, request_digest, method, payload_json,
                    claim_generation, result_json, error_json, created_at
             FROM operations
             WHERE state = 'QUEUED'
             ORDER BY created_at ASC, rowid ASC
             LIMIT 1",
        )?;
        let mut rows = stmt.query([])?;
        if let Some(r) = rows.next()? {
            Some((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, Option<String>>(8)?,
                r.get::<_, Option<String>>(9)?,
                r.get::<_, i64>(10)? as u64,
                r.get::<_, Option<String>>(11)?,
                r.get::<_, Option<String>>(12)?,
                r.get::<_, String>(13)?,
            ))
        } else {
            None
        }
    };

    let Some((
        op_id_str,
        proj_id_str,
        ws_id_str,
        b_id_str,
        client_req_str,
        principal,
        capability_audience,
        request_digest,
        method,
        payload_json,
        current_gen,
        result_json,
        error_json,
        created_at,
    )) = candidate
    else {
        return Ok(None);
    };

    let next_gen = ClaimGeneration::new(current_gen).next();
    let now = OffsetDateTime::now_utc();
    let lease_until = (now + time::Duration::seconds(lease_seconds as i64))
        .format(&Rfc3339)
        .unwrap_or_default();
    let now_str = now.format(&Rfc3339).unwrap_or_default();

    let rows = tx.execute(
        "UPDATE operations
         SET state = 'CLAIMED', claim_generation = ?1, worker_lease_until = ?2, updated_at = ?3
         WHERE operation_id = ?4 AND state = 'QUEUED' AND claim_generation = ?5",
        params![
            next_gen.as_u64(),
            lease_until,
            now_str,
            op_id_str,
            current_gen
        ],
    )?;

    if rows == 0 {
        return Ok(None);
    }

    tx.commit()?;

    let operation_id = uuid::Uuid::parse_str(&op_id_str)
        .map(OperationId::from_uuid)
        .map_err(|e| StateStoreError::MalformedRecord(format!("Invalid operation_id UUID: {e}")))?;
    let project_id = uuid::Uuid::parse_str(&proj_id_str)
        .map(ProjectId::from_uuid)
        .map_err(|e| StateStoreError::MalformedRecord(format!("Invalid project_id UUID: {e}")))?;
    let workspace_id = match ws_id_str {
        Some(s) => Some(
            uuid::Uuid::parse_str(&s)
                .map(WorkspaceId::from_uuid)
                .map_err(|e| {
                    StateStoreError::MalformedRecord(format!("Invalid workspace_id UUID: {e}"))
                })?,
        ),
        None => None,
    };
    let batch_id = match b_id_str {
        Some(s) => Some(
            uuid::Uuid::parse_str(&s)
                .map(BatchId::from_uuid)
                .map_err(|e| {
                    StateStoreError::MalformedRecord(format!("Invalid batch_id UUID: {e}"))
                })?,
        ),
        None => None,
    };

    let record = crate::schema::OperationRecord {
        operation_id,
        project_id,
        workspace_id,
        batch_id,
        client_request_id: domain::ClientRequestId::new(client_req_str),
        principal,
        capability_audience,
        request_digest,
        method,
        payload_json,
        state: OperationState::Claimed,
        claim_generation: next_gen.as_u64(),
        worker_lease_until: Some(lease_until),
        result_json,
        error_json,
        created_at,
        updated_at: now_str,
    };

    Ok(Some((record, next_gen)))
}

#[allow(clippy::too_many_arguments)]
pub fn append_output_stream_chunk(
    conn: &mut Connection,
    operation_id: OperationId,
    expected_generation: ClaimGeneration,
    attempt_id: &str,
    stream_kind: &str,
    sequence: u64,
    payload_bytes: &[u8],
    status: &str,
) -> Result<String, StateStoreError> {
    let mut stmt =
        conn.prepare("SELECT claim_generation FROM operations WHERE operation_id = ?1")?;
    let current_gen: u64 = stmt
        .query_row(params![operation_id.to_string()], |row| row.get(0))
        .map_err(|_| StateStoreError::OperationNotFound(operation_id.to_string()))?;
    if current_gen != expected_generation.as_u64() {
        return Err(StateStoreError::FencingViolation {
            current_gen,
            attempted_gen: expected_generation.as_u64(),
        });
    }

    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(payload_bytes);
    let chunk_digest = hex::encode(hasher.finalize());
    let chunk_id = format!("chk-{}", uuid::Uuid::now_v7());
    let now = current_timestamp_rfc3339();

    conn.execute(
        "INSERT INTO output_streams (
            chunk_id, operation_id, attempt_id, stream_kind, sequence,
            byte_count, chunk_digest, payload_bytes, status, created_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            chunk_id,
            operation_id.to_string(),
            attempt_id,
            stream_kind,
            sequence as i64,
            payload_bytes.len() as i64,
            chunk_digest,
            payload_bytes,
            status,
            now
        ],
    )?;

    Ok(chunk_id)
}

pub fn record_approval(
    conn: &mut Connection,
    approval: &crate::schema::ApprovalRecord,
) -> Result<(), StateStoreError> {
    conn.execute(
        "INSERT INTO approvals (
            approval_id, project_id, workspace_id, batch_id,
            manifest_digest, review_artifact_digest, approved_by,
            user_presence_method, acknowledged_truncation, expires_at, revoked_at, created_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            approval.approval_id,
            approval.project_id.to_string(),
            approval.workspace_id.to_string(),
            approval.batch_id.to_string(),
            approval.manifest_digest,
            approval.review_artifact_digest,
            approval.approved_by,
            approval.user_presence_method,
            if approval.acknowledged_truncation {
                1i64
            } else {
                0i64
            },
            approval.expires_at,
            approval.revoked_at,
            approval.created_at
        ],
    )?;
    Ok(())
}

pub fn record_publish_barrier(
    conn: &mut Connection,
    batch_id: BatchId,
    barrier: &str,
) -> Result<(), StateStoreError> {
    let now = current_timestamp_rfc3339();
    conn.execute(
        "INSERT INTO publish_barriers (batch_id, barrier, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(batch_id) DO UPDATE SET barrier = ?2, updated_at = ?4",
        params![batch_id.to_string(), barrier, now, now],
    )?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn record_publish_file_prepared(
    conn: &mut Connection,
    batch_id: BatchId,
    relative_path: &str,
    change_type: &str,
    before_blob: Option<&str>,
    after_blob: Option<&str>,
    backup_path: Option<&str>,
    temporary_path: Option<&str>,
    evidence: &crate::schema::TargetIdentityEvidenceRow,
) -> Result<String, StateStoreError> {
    let journal_id = format!("pj-{}", uuid::Uuid::now_v7());
    let now = current_timestamp_rfc3339();
    conn.execute(
        "INSERT INTO publish_journal (
            journal_id, batch_id, relative_path, change_type, before_blob, after_blob,
            backup_path, temporary_path, step, created_at, updated_at,
            target_volume_id, target_file_id, observed_before_hash, intended_after_hash, target_existed
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'PREPARED', ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        params![
            journal_id,
            batch_id.to_string(),
            relative_path,
            change_type,
            before_blob,
            after_blob,
            backup_path,
            temporary_path,
            now,
            now,
            evidence.target_volume_id,
            evidence.target_file_id,
            evidence.observed_before_hash,
            evidence.intended_after_hash,
            evidence.target_existed.map(|b| b as i64),
        ],
    )?;
    Ok(journal_id)
}

pub fn update_publish_file_step(
    conn: &mut Connection,
    journal_id: &str,
    step: &str,
) -> Result<(), StateStoreError> {
    let now = current_timestamp_rfc3339();
    conn.execute(
        "UPDATE publish_journal SET step = ?1, updated_at = ?2 WHERE journal_id = ?3",
        params![step, now, journal_id],
    )?;
    Ok(())
}

pub fn delete_blob_reference(
    conn: &mut Connection,
    project_id: ProjectId,
    digest: &str,
) -> Result<(), StateStoreError> {
    conn.execute(
        "DELETE FROM blobs WHERE project_id = ?1 AND blob_digest = ?2",
        params![project_id.to_string(), digest],
    )?;
    Ok(())
}

pub fn wal_checkpoint(conn: &mut Connection) -> Result<(), StateStoreError> {
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
    Ok(())
}
