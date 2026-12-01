use crate::coordinator::{CoordinatorError, DaemonCoordinator};
use crate::ipc::{AgentEndpointListener, ControlEndpointListener};
use crate::keys::{KeyStoreError, load_or_init_keys};
use content_store::{BlobStore, BlobStoreError, QuotaConfig, QuotaManager};
use scheduler::WorkerConfig;
use state_store::{StateStoreError, StateStoreWriter};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum DaemonRunError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Key store error: {0}")]
    Keys(#[from] KeyStoreError),
    #[error("State store error: {0}")]
    StateStore(#[from] StateStoreError),
    #[error("Blob store error: {0}")]
    BlobStore(#[from] BlobStoreError),
    #[error("Startup reconciliation or coordinator error: {0}")]
    Coordinator(#[from] CoordinatorError),
    #[error("Agent IPC listener error: {0}")]
    AgentListener(#[from] crate::ipc::ListenerError),
    #[error("Control IPC listener error: {0}")]
    ControlListener(#[from] crate::ipc::ControlListenerError),
}

/// Authoritative runtime options for the shared daemon runner (`porygon-daemon` & `porygon daemon run`).
#[derive(Debug, Clone)]
pub struct DaemonRunOptions {
    pub agent_endpoint: String,
    pub control_endpoint: String,
    pub data_dir: PathBuf,
    pub quota_bytes: u64,
    pub recovery_reserve_bytes: u64,
    pub worker_concurrency: usize,
    pub agent_limit: usize,
    pub control_limit: usize,
    /// Optional path written once startup reconciliation completes and both IPC listeners are bound.
    pub ready_file: Option<PathBuf>,
    /// Optional path monitored for graceful shutdown trigger (deleting or writing triggers clean stop).
    pub shutdown_file: Option<PathBuf>,
}

impl DaemonRunOptions {
    pub fn from_resolved(resolved: &config::ResolvedConfig) -> Self {
        Self {
            agent_endpoint: resolved.daemon_endpoint.clone(),
            control_endpoint: resolved.control_endpoint.clone(),
            data_dir: resolved.data_dir.clone(),
            quota_bytes: resolved.quota_bytes,
            recovery_reserve_bytes: resolved.recovery_reserve_bytes,
            worker_concurrency: resolved.worker_concurrency.max(1),
            agent_limit: 32,
            control_limit: 16,
            ready_file: None,
            shutdown_file: None,
        }
    }
}

/// Runs the Porygon daemon following the exact `docs/operations/daemon-lifecycle.md` startup and
/// shutdown order, terminating cleanly on `Ctrl+C` / `SIGTERM` (or optional `shutdown_file`).
pub fn run_daemon(opts: DaemonRunOptions) -> Result<(), DaemonRunError> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let shutdown_file = opts.shutdown_file.clone();

    rt.spawn(async move {
        let mut file_watch = tokio::time::interval(Duration::from_millis(50));
        loop {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {
                    let _ = tx.send(());
                    break;
                }
                _ = wait_unix_sigterm() => {
                    let _ = tx.send(());
                    break;
                }
                _ = file_watch.tick() => {
                    if let Some(ref sf) = shutdown_file {
                        if sf.exists() {
                            let _ = tx.send(());
                            break;
                        }
                    }
                }
            }
        }
    });

    rt.block_on(run_daemon_with_shutdown(opts, rx))
}

#[cfg(unix)]
async fn wait_unix_sigterm() {
    if let Ok(mut sig) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        sig.recv().await;
    } else {
        std::future::pending::<()>().await;
    }
}

#[cfg(not(unix))]
async fn wait_unix_sigterm() {
    std::future::pending::<()>().await;
}

/// Shared daemon runner with an injectable shutdown signal (for both production and tests).
pub async fn run_daemon_with_shutdown(
    opts: DaemonRunOptions,
    shutdown_rx: tokio::sync::oneshot::Receiver<()>,
) -> Result<(), DaemonRunError> {
    // 1. Prepare data directory and load/initialize persisted encryption & audit keys.
    std::fs::create_dir_all(&opts.data_dir)?;
    let keys = load_or_init_keys(&opts.data_dir)?;
    let key_provider = keys.build_key_provider()?;

    let db_path = opts.data_dir.join("state.db");
    let blob_dir = opts.data_dir.join("blobs");
    let scratch_dir = opts.data_dir.join("publish_scratch");
    std::fs::create_dir_all(&blob_dir)?;
    std::fs::create_dir_all(&scratch_dir)?;

    // 2. Open StateStoreWriter (runs schema migrations, PRAGMA foreign_keys = ON, WAL, synchronous=FULL).
    let state_writer = Arc::new(StateStoreWriter::new(
        &db_path,
        keys.audit_hmac_key.clone(),
    )?);

    // 3. Initialize QuotaManager & BlobStore (with configurable reserve).
    let mut quota_cfg = QuotaConfig::default();
    quota_cfg.total_quota_bytes = opts.quota_bytes;
    quota_cfg.min_recovery_reserve_bytes = opts.recovery_reserve_bytes;
    let quota_mgr = Arc::new(QuotaManager::new(quota_cfg));
    let blob_store = Arc::new(BlobStore::new(&blob_dir, quota_mgr)?);

    // 4. Construct DaemonCoordinator with real execution services & keys.
    let coordinator = Arc::new(
        DaemonCoordinator::new(
            state_writer.clone(),
            &blob_dir,
            opts.agent_limit,
            opts.control_limit,
        )
        .with_execution_services(blob_store, key_provider, &scratch_dir)
        .with_audit_hmac_key(keys.audit_hmac_key)
        .with_quota_limit_bytes(opts.quota_bytes),
    );

    // 5. Strict startup reconciliation BEFORE accepting any IPC mutations:
    //    PRAGMA integrity_check -> audit.anchor (fail-closed) -> stale leases -> content reconcile -> publish recovery.
    let summary = coordinator.startup_strict()?;
    eprintln!(
        "[porygon-daemon] startup reconciliation passed (stale_leases={}, temp_blobs_cleaned={}, publish_recovery={})",
        summary.stale_leases_reclaimed,
        summary.temporary_blobs_cleaned,
        summary.publish_recovery_triggered,
    );

    // 6. Start fenced background WorkerLoop.
    let worker_handle = coordinator.spawn_worker_loop(WorkerConfig {
        poll_interval: Duration::from_millis(15),
        lease_seconds: 120,
        worker_concurrency: opts.worker_concurrency.max(1),
    })?;

    // 7. Bind role-separated Agent IPC and Trusted Control IPC listeners simultaneously.
    let mut agent_listener = AgentEndpointListener::new(&opts.agent_endpoint);
    agent_listener.start(coordinator.clone())?;
    let mut control_listener = ControlEndpointListener::new(&opts.control_endpoint);
    control_listener.start(coordinator.clone())?;

    eprintln!(
        "[porygon-daemon] listening agent='{}' control='{}' data_dir='{}'",
        opts.agent_endpoint,
        opts.control_endpoint,
        opts.data_dir.display()
    );

    if let Some(ref ready_path) = opts.ready_file {
        if let Some(parent) = ready_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let payload = serde_json::json!({
            "pid": std::process::id(),
            "agent_endpoint": opts.agent_endpoint,
            "control_endpoint": opts.control_endpoint,
            "data_dir": opts.data_dir.to_string_lossy(),
        });
        let _ = std::fs::write(ready_path, payload.to_string());
    }

    // 8. Await shutdown signal.
    let _ = shutdown_rx.await;
    eprintln!("[porygon-daemon] shutdown signal received; draining...");

    // 9. Ordered graceful shutdown (docs/operations/daemon-lifecycle.md §Stop):
    //    1) Stop accepting new IPC mutations & drain active permits
    coordinator.trigger_graceful_shutdown();
    //    2) Stop IPC listeners
    agent_listener.stop();
    control_listener.stop();
    //    3) Stop worker loop and wait for active attempt to finish
    worker_handle.stop_and_join();
    coordinator.runtime().release_all_permits();
    //    4) Flush audit.anchor and checkpoint SQLite WAL
    coordinator.flush_audit_anchor_and_checkpoint()?;
    //    5) Close SQLite cleanly on drop
    drop(coordinator);
    drop(state_writer);

    eprintln!("[porygon-daemon] graceful shutdown complete");
    Ok(())
}
