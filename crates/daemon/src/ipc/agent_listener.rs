use crate::coordinator::DaemonCoordinator;
use crate::ipc::agent_dispatcher::AgentRpcDispatcher;
use crate::ipc::auth::PeerIdentity;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ListenerError {
    #[error("Failed to bind Agent endpoint '{endpoint_path}': {reason}")]
    BindFailed {
        endpoint_path: String,
        reason: String,
    },
    #[error("I/O error in listener: {0}")]
    Io(#[from] std::io::Error),
}

/// Manages the OS listener lifecycle for the Agent IPC endpoint (Spec §20, §24).
pub struct AgentEndpointListener {
    endpoint_path: String,
    running: Arc<AtomicBool>,
    worker_thread: Option<JoinHandle<()>>,
}

impl AgentEndpointListener {
    pub fn new(endpoint_path: impl Into<String>) -> Self {
        Self {
            endpoint_path: endpoint_path.into(),
            running: Arc::new(AtomicBool::new(false)),
            worker_thread: None,
        }
    }

    pub fn endpoint_path(&self) -> &str {
        &self.endpoint_path
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    pub fn start(&mut self, coordinator: Arc<DaemonCoordinator>) -> Result<(), ListenerError> {
        let endpoint_path = self.endpoint_path.clone();
        let running = self.running.clone();
        running.store(true, Ordering::SeqCst);

        let (init_tx, init_rx) = std::sync::mpsc::sync_channel::<Result<(), ListenerError>>(1);

        let handle = thread::spawn(move || {
            #[cfg(windows)]
            {
                use crate::ipc::endpoint_windows::WindowsPipeServer;
                let server = match WindowsPipeServer::new(&endpoint_path) {
                    Ok(s) => {
                        let _ = init_tx.send(Ok(()));
                        s
                    }
                    Err(e) => {
                        let _ = init_tx.send(Err(ListenerError::BindFailed {
                            endpoint_path: endpoint_path.clone(),
                            reason: e.to_string(),
                        }));
                        return;
                    }
                };

                while running.load(Ordering::SeqCst) {
                    match server.accept() {
                        Ok(mut stream) => {
                            let peer = stream.identity().clone();
                            let dispatcher =
                                AgentRpcDispatcher::new(coordinator.clone(), endpoint_path.clone())
                                    .with_peer_identity(peer);
                            dispatcher.serve_connection(&mut stream);
                            stream.disconnect();
                        }
                        Err(_) => {
                            thread::sleep(std::time::Duration::from_millis(10));
                        }
                    }
                }
            }

            #[cfg(unix)]
            {
                use crate::ipc::endpoint_linux::LinuxUnixServer;
                let server = match LinuxUnixServer::new(&endpoint_path) {
                    Ok(s) => {
                        let _ = init_tx.send(Ok(()));
                        s
                    }
                    Err(e) => {
                        let _ = init_tx.send(Err(ListenerError::BindFailed {
                            endpoint_path: endpoint_path.clone(),
                            reason: e.to_string(),
                        }));
                        return;
                    }
                };

                while running.load(Ordering::SeqCst) {
                    match server.accept() {
                        Ok((stream, identity)) => {
                            let d =
                                AgentRpcDispatcher::new(coordinator.clone(), endpoint_path.clone())
                                    .with_peer_identity(identity);
                            thread::spawn(move || {
                                d.serve_connection(stream);
                            });
                        }
                        Err(_) => {
                            thread::sleep(std::time::Duration::from_millis(10));
                        }
                    }
                }
            }

            let _ = &coordinator;
            let _: Option<PeerIdentity> = None;
        });

        let init_res = init_rx
            .recv()
            .map_err(|_| ListenerError::BindFailed {
                endpoint_path: self.endpoint_path.clone(),
                reason: "Listener thread exited before initialization".to_string(),
            })
            .and_then(|res| res);

        if let Err(e) = init_res {
            self.running.store(false, Ordering::SeqCst);
            let _ = handle.join();
            return Err(e);
        }

        self.worker_thread = Some(handle);
        Ok(())
    }

    pub fn stop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        if let Some(h) = self.worker_thread.take() {
            #[cfg(windows)]
            {
                let _ = crate::ipc::endpoint_windows::connect_named_pipe(&self.endpoint_path);
            }
            #[cfg(unix)]
            {
                let _ = std::os::unix::net::UnixStream::connect(&self.endpoint_path);
            }
            let _ = h.join();
        }
    }
}

impl Drop for AgentEndpointListener {
    fn drop(&mut self) {
        self.stop();
    }
}
