use domain::{AttemptId, ClaimGeneration, OperationId, OperationState};
use state_store::{OperationRecord, StateStoreWriter};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// Output produced by an operation executor upon successful execution.
#[derive(Debug, Clone, Default)]
pub struct ExecutionOutcome {
    pub result_json: Option<String>,
    pub stdout: Option<Vec<u8>>,
    pub stderr: Option<Vec<u8>>,
}

/// Plug-in execution handler invoked by the fenced background worker loop.
pub trait OperationExecutor: Send + Sync {
    fn execute(
        &self,
        op: &OperationRecord,
        claim_generation: ClaimGeneration,
        attempt_id: AttemptId,
    ) -> Result<ExecutionOutcome, String>;
}

/// Configuration for the fenced background worker loop.
#[derive(Debug, Clone)]
pub struct WorkerConfig {
    pub poll_interval: Duration,
    pub lease_seconds: u64,
    pub worker_concurrency: usize,
}

impl Default for WorkerConfig {
    fn default() -> Self {
        Self {
            poll_interval: Duration::from_millis(15),
            lease_seconds: 120,
            worker_concurrency: 2,
        }
    }
}

/// Handle controlling one or more background worker threads.
pub struct WorkerHandle {
    stop_flag: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl WorkerHandle {
    /// Signals all worker threads to stop claiming new operations.
    pub fn signal_stop(&self) {
        self.stop_flag.store(true, Ordering::SeqCst);
    }

    /// Signals stop and blocks until all worker threads finish their current operation.
    pub fn stop_and_join(mut self) {
        self.signal_stop();
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
    }
}

impl Drop for WorkerHandle {
    fn drop(&mut self) {
        self.signal_stop();
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
    }
}

/// Background worker runtime that claims `QUEUED` operations under monotonic `claim_generation`
/// fencing, executes them, persists output streams & terminal states, and invokes completion hooks.
pub struct WorkerLoop;

impl WorkerLoop {
    pub fn spawn(
        state_store: Arc<StateStoreWriter>,
        executor: Arc<dyn OperationExecutor>,
        on_complete: Arc<dyn Fn(&OperationId) + Send + Sync>,
        config: WorkerConfig,
    ) -> WorkerHandle {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let concurrency = config.worker_concurrency.max(1);
        let mut threads = Vec::with_capacity(concurrency);

        for idx in 0..concurrency {
            let store = state_store.clone();
            let exec = executor.clone();
            let complete_cb = on_complete.clone();
            let stop = stop_flag.clone();
            let poll_interval = config.poll_interval;
            let lease_seconds = config.lease_seconds;

            let handle = thread::Builder::new()
                .name(format!("porygon-worker-{idx}"))
                .spawn(move || {
                    run_single_worker(store, exec, complete_cb, stop, poll_interval, lease_seconds);
                })
                .expect("Failed to spawn Porygon worker thread");
            threads.push(handle);
        }

        WorkerHandle { stop_flag, threads }
    }
}

fn run_single_worker(
    store: Arc<StateStoreWriter>,
    executor: Arc<dyn OperationExecutor>,
    on_complete: Arc<dyn Fn(&OperationId) + Send + Sync>,
    stop: Arc<AtomicBool>,
    poll_interval: Duration,
    lease_seconds: u64,
) {
    while !stop.load(Ordering::SeqCst) {
        let claimed = match store.claim_next_queued_operation(lease_seconds) {
            Ok(Some(item)) => item,
            Ok(None) => {
                thread::sleep(poll_interval);
                continue;
            }
            Err(_) => {
                thread::sleep(poll_interval);
                continue;
            }
        };

        let (op, claim_gen) = claimed;
        let op_id = op.operation_id;

        // Transition Claimed -> Running under active claim_generation fencing.
        if store
            .update_operation_state(op_id, claim_gen, OperationState::Running, None, None)
            .is_err()
        {
            on_complete(&op_id);
            continue;
        }

        let attempt_id = AttemptId::new_v7();
        let attempt_str = attempt_id.to_string();

        match executor.execute(&op, claim_gen, attempt_id) {
            Ok(outcome) => {
                if let Some(stdout) = outcome.stdout {
                    if !stdout.is_empty() {
                        let _ = store.append_output_stream_chunk(
                            op_id,
                            claim_gen,
                            &attempt_str,
                            "STDOUT",
                            1,
                            stdout,
                            "COMPLETE",
                        );
                    }
                }
                if let Some(stderr) = outcome.stderr {
                    if !stderr.is_empty() {
                        let _ = store.append_output_stream_chunk(
                            op_id,
                            claim_gen,
                            &attempt_str,
                            "STDERR",
                            1,
                            stderr,
                            "COMPLETE",
                        );
                    }
                }

                let _ = store.update_operation_state(
                    op_id,
                    claim_gen,
                    OperationState::Succeeded,
                    outcome.result_json,
                    None,
                );
            }
            Err(err_msg) => {
                let err_json = serde_json::json!({ "error": err_msg }).to_string();
                let _ = store.update_operation_state(
                    op_id,
                    claim_gen,
                    OperationState::Failed,
                    None,
                    Some(err_json),
                );
            }
        }

        on_complete(&op_id);
    }
}
