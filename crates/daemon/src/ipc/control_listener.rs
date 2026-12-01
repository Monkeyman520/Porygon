use crate::coordinator::DaemonCoordinator;
use crate::ipc::control_dispatcher::ControlRpcDispatcher;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ControlListenerError {
    #[error("Failed to bind Control endpoint '{endpoint_path}': {reason}")]
    BindFailed {
        endpoint_path: String,
        reason: String,
    },
    #[error("I/O error in Control listener: {0}")]
    Io(#[from] std::io::Error),
}

/// Manages the OS listener lifecycle for the Trusted Control IPC endpoint (Spec §7.1, §20).
pub struct ControlEndpointListener {
    endpoint_path: String,
    running: Arc<AtomicBool>,
    worker_thread: Option<JoinHandle<()>>,
}

impl ControlEndpointListener {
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

    pub fn start(
        &mut self,
        coordinator: Arc<DaemonCoordinator>,
    ) -> Result<(), ControlListenerError> {
        let endpoint_path = self.endpoint_path.clone();
        let running = self.running.clone();
        running.store(true, Ordering::SeqCst);

        let (init_tx, init_rx) =
            std::sync::mpsc::sync_channel::<Result<(), ControlListenerError>>(1);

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
                        let _ = init_tx.send(Err(ControlListenerError::BindFailed {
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
                            let dispatcher = ControlRpcDispatcher::new(
                                coordinator.clone(),
                                endpoint_path.clone(),
                            )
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
                        let _ = init_tx.send(Err(ControlListenerError::BindFailed {
                            endpoint_path: endpoint_path.clone(),
                            reason: e.to_string(),
                        }));
                        return;
                    }
                };

                while running.load(Ordering::SeqCst) {
                    match server.accept() {
                        Ok((stream, identity)) => {
                            let d = ControlRpcDispatcher::new(
                                coordinator.clone(),
                                endpoint_path.clone(),
                            )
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
        });

        let init_res = init_rx
            .recv()
            .map_err(|_| ControlListenerError::BindFailed {
                endpoint_path: self.endpoint_path.clone(),
                reason: "Control listener thread exited before initialization".to_string(),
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

impl Drop for ControlEndpointListener {
    fn drop(&mut self) {
        self.stop();
    }
}
