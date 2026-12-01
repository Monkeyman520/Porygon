use rusqlite::{Connection, Result};
use sha2::{Digest, Sha256};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum MigrationError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("Checksum mismatch for migration {version}: expected {expected}, found {found}")]
    ChecksumMismatch {
        version: u32,
        expected: String,
        found: String,
    },
    #[error(
        "Database has newer schema version {db_version} than supported binary version {binary_version}"
    )]
    VersionDowngrade {
        db_version: u32,
        binary_version: u32,
    },
}

pub struct Migration {
    pub version: u32,
    pub name: &'static str,
    pub sql: &'static str,
}

pub const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "initial_schema",
        sql: r#"
        CREATE TABLE IF NOT EXISTS _schema_migrations (
            version INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            checksum TEXT NOT NULL,
            applied_at TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS projects (
            project_id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            created_at TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS workspaces (
            workspace_id TEXT PRIMARY KEY,
            project_id TEXT NOT NULL REFERENCES projects(project_id),
            canonical_root TEXT NOT NULL,
            volume_id TEXT NOT NULL,
            security_grade TEXT NOT NULL,
            created_at TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS batches (
            batch_id TEXT PRIMARY KEY,
            workspace_id TEXT NOT NULL REFERENCES workspaces(workspace_id),
            project_id TEXT NOT NULL REFERENCES projects(project_id),
            state TEXT NOT NULL CHECK (state IN ('OPEN', 'PREPARING', 'SEALED', 'VALIDATING', 'WAITING_APPROVAL', 'PUBLISHING', 'PUBLISHED', 'ABORTING_QUOTA', 'ABORTED_QUOTA', 'CONFLICTED', 'RECOVERY_REQUIRED')),
            base_commit_hash TEXT,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS operations (
            operation_id TEXT PRIMARY KEY,
            project_id TEXT NOT NULL REFERENCES projects(project_id),
            workspace_id TEXT REFERENCES workspaces(workspace_id),
            batch_id TEXT REFERENCES batches(batch_id),
            client_request_id TEXT NOT NULL,
            principal TEXT NOT NULL,
            capability_audience TEXT NOT NULL,
            request_digest TEXT NOT NULL,
            state TEXT NOT NULL CHECK (state IN ('RECEIVED', 'VALIDATED', 'WAITING_APPROVAL', 'QUEUED', 'CLAIMED', 'RUNNING', 'VERIFYING', 'SUCCEEDED', 'FAILED', 'CANCEL_REQUESTED', 'CANCELLED', 'UNKNOWN', 'RECOVERY_REQUIRED')),
            claim_generation INTEGER NOT NULL DEFAULT 0,
            worker_lease_until TEXT,
            result_json TEXT,
            error_json TEXT,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            CONSTRAINT uq_client_request UNIQUE (principal, capability_audience, project_id, client_request_id)
        );

        CREATE TABLE IF NOT EXISTS audit_events (
            event_id TEXT PRIMARY KEY,
            sequence INTEGER NOT NULL UNIQUE,
            operation_id TEXT REFERENCES operations(operation_id),
            batch_id TEXT REFERENCES batches(batch_id),
            event_type TEXT NOT NULL,
            payload_json TEXT NOT NULL,
            prev_hash TEXT NOT NULL,
            hash TEXT NOT NULL,
            created_at TEXT NOT NULL
        );

        CREATE INDEX IF NOT EXISTS idx_operations_state ON operations(state);
        CREATE INDEX IF NOT EXISTS idx_audit_events_seq ON audit_events(sequence);
        "#,
    },
    Migration {
        version: 2,
        name: "blob_references_and_change_blobs",
        sql: r#"
        CREATE TABLE IF NOT EXISTS blobs (
            blob_digest TEXT NOT NULL,
            project_id TEXT NOT NULL REFERENCES projects(project_id),
            size_bytes INTEGER NOT NULL,
            created_at TEXT NOT NULL,
            PRIMARY KEY (project_id, blob_digest)
        );

        CREATE TABLE IF NOT EXISTS mutation_intents (
            intent_id TEXT PRIMARY KEY,
            batch_id TEXT NOT NULL REFERENCES batches(batch_id),
            operation_id TEXT NOT NULL REFERENCES operations(operation_id),
            state TEXT NOT NULL CHECK (state IN ('PREPARING', 'COMMITTED', 'ABORTED')),
            payload_json TEXT NOT NULL,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS change_blobs (
            change_id TEXT PRIMARY KEY,
            project_id TEXT NOT NULL REFERENCES projects(project_id),
            workspace_id TEXT NOT NULL REFERENCES workspaces(workspace_id),
            batch_id TEXT NOT NULL REFERENCES batches(batch_id),
            operation_id TEXT NOT NULL REFERENCES operations(operation_id),
            sequence INTEGER NOT NULL,
            change_type TEXT NOT NULL,
            original_path TEXT NOT NULL,
            resolved_path TEXT NOT NULL,
            project_relative_path TEXT NOT NULL,
            before_blob TEXT,
            after_blob TEXT,
            patch_blob TEXT,
            before_metadata_json TEXT,
            after_metadata_json TEXT,
            format_decision_source TEXT,
            created_at TEXT NOT NULL,
            CONSTRAINT uq_batch_sequence UNIQUE (batch_id, sequence)
        );

        CREATE INDEX IF NOT EXISTS idx_change_blobs_batch ON change_blobs(batch_id);
        CREATE INDEX IF NOT EXISTS idx_mutation_intents_batch ON mutation_intents(batch_id);
        "#,
    },
    Migration {
        version: 3,
        name: "workspaces_git_commit_hash",
        sql: r#"
        ALTER TABLE workspaces ADD COLUMN git_commit_hash TEXT;
        "#,
    },
    Migration {
        version: 4,
        name: "baseline_entries",
        sql: r#"
        CREATE TABLE IF NOT EXISTS baseline_entries (
            batch_id TEXT NOT NULL REFERENCES batches(batch_id),
            project_id TEXT NOT NULL REFERENCES projects(project_id),
            workspace_id TEXT NOT NULL REFERENCES workspaces(workspace_id),
            relative_path TEXT NOT NULL,
            blob_digest TEXT NOT NULL,
            size_bytes INTEGER NOT NULL,
            is_untracked INTEGER NOT NULL,
            requires_approval INTEGER NOT NULL,
            created_at TEXT NOT NULL,
            PRIMARY KEY (batch_id, relative_path)
        );

        CREATE INDEX IF NOT EXISTS idx_baseline_entries_batch ON baseline_entries(batch_id);
        "#,
    },
    Migration {
        version: 5,
        name: "batch_head_revision_and_change_lineage",
        sql: r#"
        ALTER TABLE batches ADD COLUMN head_revision INTEGER NOT NULL DEFAULT 0;
        ALTER TABLE change_blobs ADD COLUMN parent_revision INTEGER NOT NULL DEFAULT 0;
        ALTER TABLE change_blobs ADD COLUMN attempt_id TEXT;
        "#,
    },
    Migration {
        version: 6,
        name: "output_streams_and_projections",
        sql: r#"
        CREATE TABLE IF NOT EXISTS output_streams (
            chunk_id TEXT PRIMARY KEY,
            operation_id TEXT NOT NULL REFERENCES operations(operation_id),
            attempt_id TEXT NOT NULL,
            stream_kind TEXT NOT NULL CHECK (stream_kind IN ('STDOUT', 'STDERR')),
            sequence INTEGER NOT NULL,
            byte_count INTEGER NOT NULL,
            chunk_digest TEXT NOT NULL,
            payload_bytes BLOB,
            status TEXT NOT NULL CHECK (status IN ('COMPLETE', 'TRUNCATED', 'LOST')),
            created_at TEXT NOT NULL,
            CONSTRAINT uq_attempt_stream_seq UNIQUE (attempt_id, stream_kind, sequence)
        );

        CREATE INDEX IF NOT EXISTS idx_output_streams_op ON output_streams(operation_id);
        CREATE INDEX IF NOT EXISTS idx_output_streams_attempt ON output_streams(attempt_id, stream_kind);
        "#,
    },
    Migration {
        version: 7,
        name: "database_epoch_and_checkpoints",
        sql: r#"
        CREATE TABLE IF NOT EXISTS database_epoch (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            epoch_counter INTEGER NOT NULL DEFAULT 1,
            epoch_nonce TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );

        INSERT OR IGNORE INTO database_epoch (id, epoch_counter, epoch_nonce, updated_at)
        VALUES (1, 1, 'initial-epoch-00000000', '1970-01-01T00:00:00Z');

        CREATE TABLE IF NOT EXISTS audit_checkpoints (
            checkpoint_id TEXT PRIMARY KEY,
            sequence INTEGER NOT NULL REFERENCES audit_events(sequence),
            database_epoch INTEGER NOT NULL,
            audit_hash TEXT NOT NULL,
            signature_hex TEXT NOT NULL,
            created_at TEXT NOT NULL
        );

        CREATE INDEX IF NOT EXISTS idx_audit_checkpoints_seq ON audit_checkpoints(sequence);
        "#,
    },
    Migration {
        version: 8,
        name: "runtime_journals_and_host_calls",
        sql: r#"
        CREATE TABLE IF NOT EXISTS worktree_journal (
            worktree_id TEXT PRIMARY KEY,
            batch_id TEXT NOT NULL,
            worktree_path TEXT NOT NULL UNIQUE,
            branch_name TEXT,
            locked INTEGER NOT NULL DEFAULT 1,
            lock_reason TEXT,
            status TEXT NOT NULL CHECK (status IN ('ACTIVE', 'REMOVED')),
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_worktree_journal_batch ON worktree_journal(batch_id);
        CREATE INDEX IF NOT EXISTS idx_worktree_journal_status ON worktree_journal(status);

        CREATE TABLE IF NOT EXISTS monty_host_calls (
            host_call_id TEXT PRIMARY KEY,
            operation_id TEXT NOT NULL,
            code_digest TEXT NOT NULL,
            suspension_sequence INTEGER NOT NULL,
            call_digest TEXT NOT NULL,
            request_json TEXT NOT NULL,
            result_json TEXT NOT NULL,
            created_at TEXT NOT NULL,
            CONSTRAINT uq_op_seq UNIQUE (operation_id, suspension_sequence)
        );
        CREATE INDEX IF NOT EXISTS idx_host_calls_op ON monty_host_calls(operation_id);

        CREATE TABLE IF NOT EXISTS publish_journal (
            journal_id TEXT PRIMARY KEY,
            batch_id TEXT NOT NULL,
            relative_path TEXT NOT NULL,
            change_type TEXT NOT NULL,
            before_blob TEXT,
            after_blob TEXT,
            backup_path TEXT,
            temporary_path TEXT,
            step TEXT NOT NULL CHECK (step IN ('PREPARED', 'PREIMAGE_BACKED_UP', 'REPLACED', 'ROLLED_BACK', 'CLEANED_UP')),
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_publish_journal_batch ON publish_journal(batch_id);

        CREATE TABLE IF NOT EXISTS publish_barriers (
            batch_id TEXT PRIMARY KEY,
            barrier TEXT NOT NULL CHECK (barrier IN ('START_PUBLISH', 'COMMIT_DECIDED', 'PUBLISHED', 'ROLLBACK_DECIDED', 'ROLLED_BACK', 'RECOVERY_REQUIRED')),
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        "#,
    },
    Migration {
        version: 9,
        name: "publish_journal_identity_binding",
        sql: "ALTER TABLE publish_journal ADD COLUMN target_volume_id TEXT; \
              ALTER TABLE publish_journal ADD COLUMN target_file_id TEXT; \
              ALTER TABLE publish_journal ADD COLUMN observed_before_hash TEXT; \
              ALTER TABLE publish_journal ADD COLUMN intended_after_hash TEXT; \
              ALTER TABLE publish_journal ADD COLUMN target_existed INTEGER;",
    },
    Migration {
        version: 10,
        name: "operation_payloads_and_approvals",
        sql: r#"
        ALTER TABLE operations ADD COLUMN method TEXT;
        ALTER TABLE operations ADD COLUMN payload_json TEXT;

        CREATE TABLE IF NOT EXISTS approvals (
            approval_id TEXT PRIMARY KEY,
            project_id TEXT NOT NULL REFERENCES projects(project_id),
            workspace_id TEXT NOT NULL REFERENCES workspaces(workspace_id),
            batch_id TEXT NOT NULL REFERENCES batches(batch_id),
            manifest_digest TEXT NOT NULL,
            review_artifact_digest TEXT NOT NULL,
            approved_by TEXT NOT NULL,
            user_presence_method TEXT NOT NULL,
            acknowledged_truncation INTEGER NOT NULL DEFAULT 0,
            expires_at TEXT NOT NULL,
            revoked_at TEXT,
            created_at TEXT NOT NULL
        );

        CREATE INDEX IF NOT EXISTS idx_approvals_batch ON approvals(batch_id);
        "#,
    },
];

pub fn compute_checksum(sql: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(sql.as_bytes());
    hex::encode(hasher.finalize())
}

pub fn apply_migrations(conn: &mut Connection) -> Result<(), MigrationError> {
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         PRAGMA journal_mode = WAL;
         PRAGMA synchronous = FULL;",
    )?;

    conn.execute(
        "CREATE TABLE IF NOT EXISTS _schema_migrations (
            version INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            checksum TEXT NOT NULL,
            applied_at TEXT NOT NULL
        )",
        [],
    )?;

    let applied: Vec<(u32, String)> = {
        let mut stmt =
            conn.prepare("SELECT version, checksum FROM _schema_migrations ORDER BY version ASC")?;
        stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_, _>>()?
    };

    let max_applied = applied.last().map(|(v, _)| *v).unwrap_or(0);
    let max_supported = MIGRATIONS.last().map(|m| m.version).unwrap_or(0);

    if max_applied > max_supported {
        return Err(MigrationError::VersionDowngrade {
            db_version: max_applied,
            binary_version: max_supported,
        });
    }

    for (version, existing_checksum) in applied {
        if let Some(m) = MIGRATIONS.iter().find(|m| m.version == version) {
            let current_checksum = compute_checksum(m.sql);
            if existing_checksum != current_checksum {
                return Err(MigrationError::ChecksumMismatch {
                    version,
                    expected: existing_checksum,
                    found: current_checksum,
                });
            }
        }
    }

    let tx = conn.transaction()?;
    for m in MIGRATIONS.iter().filter(|m| m.version > max_applied) {
        let checksum = compute_checksum(m.sql);
        tx.execute_batch(m.sql)?;
        let now = time::OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_default();
        tx.execute(
            "INSERT INTO _schema_migrations (version, name, checksum, applied_at) VALUES (?1, ?2, ?3, ?4)",
            (&m.version, &m.name, &checksum, &now),
        )?;
    }
    tx.commit()?;

    Ok(())
}
