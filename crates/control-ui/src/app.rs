use crate::security::{SecurityError, SecurityPolicy};
use crate::views::approvals::{ApprovalSubmissionRequest, ApprovalVisualizer};
use crate::views::storage::StorageVisualizer;
use crate::views::trace_viewer::TraceVisualizer;
use cli::ControlClient;
use daemon::DaemonCoordinator;
use domain::{BatchId, ProjectId};
use parking_lot::Mutex;
use publisher::CanonicalReviewArtifact;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::thread::{self, JoinHandle};

/// Local sandboxed HTTP control server running strictly on loopback (Spec §18, §21.2, Plan U10).
/// Bridges UI user actions exclusively to the Trusted Control Endpoint via ControlClient.
/// Supports Server-Sent Events (SSE) `/api/events` push stream for real-time updates without page refresh.
pub struct ControlUiServer {
    security: SecurityPolicy,
    control_client: Arc<ControlClient>,
    coordinator: Arc<DaemonCoordinator>,
    registered_artifacts: Arc<Mutex<HashMap<String, CanonicalReviewArtifact>>>,
    event_subscribers: Arc<Mutex<Vec<Sender<String>>>>,
    listener: Option<TcpListener>,
    port: u16,
    running: Arc<AtomicBool>,
    worker_thread: Option<JoinHandle<()>>,
}

impl ControlUiServer {
    pub fn new(
        control_client: Arc<ControlClient>,
        coordinator: Arc<DaemonCoordinator>,
        session_token: impl Into<String>,
    ) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let security = SecurityPolicy::new(session_token).with_port(port);

        Ok(Self {
            security,
            control_client,
            coordinator,
            registered_artifacts: Arc::new(Mutex::new(HashMap::new())),
            event_subscribers: Arc::new(Mutex::new(Vec::new())),
            listener: Some(listener),
            port,
            running: Arc::new(AtomicBool::new(false)),
            worker_thread: None,
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn session_token(&self) -> &str {
        self.security.session_token()
    }

    pub fn security(&self) -> &SecurityPolicy {
        &self.security
    }

    pub fn control_client(&self) -> &Arc<ControlClient> {
        &self.control_client
    }

    /// Broadcasts a real-time event to all connected SSE browser clients (Spec §18, Acceptance 3).
    pub fn broadcast_event(&self, event_type: &str, payload_json: &str) {
        let sse_message = format!("event: {}\ndata: {}\n\n", event_type, payload_json);
        let mut subs = self.event_subscribers.lock();
        subs.retain(|tx| tx.send(sse_message.clone()).is_ok());
    }

    /// Registers a canonical review artifact for pending batch approval display and pushes SSE notification.
    pub fn register_review_artifact(&self, artifact: CanonicalReviewArtifact) {
        let batch_id = artifact.batch_id.clone();
        let digest = artifact.compute_artifact_digest();

        self.registered_artifacts
            .lock()
            .insert(batch_id.clone(), artifact);

        // Push real-time event without manual page refresh
        let event_payload = serde_json::json!({
            "event": "BATCH_SEALED",
            "batch_id": batch_id,
            "canonical_artifact_digest": digest,
        });
        self.broadcast_event("BATCH_SEALED", &event_payload.to_string());
    }

    /// Starts the background server accept loop.
    pub fn start(&mut self) -> std::io::Result<()> {
        let listener = self.listener.take().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::Other, "Listener already started")
        })?;

        let running = self.running.clone();
        running.store(true, Ordering::SeqCst);

        let security = self.security.clone();
        let control_client = self.control_client.clone();
        let coordinator = self.coordinator.clone();
        let artifacts = self.registered_artifacts.clone();
        let subscribers = self.event_subscribers.clone();

        let handle = thread::spawn(move || {
            for stream in listener.incoming() {
                if !running.load(Ordering::SeqCst) {
                    break;
                }

                if let Ok(mut s) = stream {
                    let sec = security.clone();
                    let client = control_client.clone();
                    let coord = coordinator.clone();
                    let arts = artifacts.clone();
                    let subs = subscribers.clone();
                    thread::spawn(move || {
                        handle_http_connection(&mut s, &sec, &client, &coord, &arts, &subs);
                    });
                }
            }
        });

        self.worker_thread = Some(handle);
        Ok(())
    }

    /// Stops the server.
    pub fn stop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        let _ = TcpStream::connect(format!("127.0.0.1:{}", self.port));
        if let Some(h) = self.worker_thread.take() {
            let _ = h.join();
        }
    }
}

impl Drop for ControlUiServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn handle_http_connection(
    stream: &mut TcpStream,
    security: &SecurityPolicy,
    control_client: &ControlClient,
    coordinator: &DaemonCoordinator,
    artifacts: &Arc<Mutex<HashMap<String, CanonicalReviewArtifact>>>,
    subscribers: &Arc<Mutex<Vec<Sender<String>>>>,
) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).is_err() || request_line.is_empty() {
        return;
    }

    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 2 {
        return;
    }
    let method = parts[0];
    let path = parts[1];

    let mut headers = HashMap::new();
    let mut content_length = 0;

    for line in reader.by_ref().lines() {
        let l = match line {
            Ok(v) => v,
            Err(_) => break,
        };
        let trimmed = l.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let key = k.trim().to_lowercase();
            let val = v.trim().to_string();
            if key == "content-length" {
                content_length = val.parse::<usize>().unwrap_or(0);
            }
            headers.insert(key, val);
        }
    }

    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        let _ = reader.read_exact(&mut body);
    }

    // Security validation (Spec §18, U10: Host, Origin, CSRF token)
    if let Err(err) = security.validate_request(method, &headers) {
        let status_code = match err {
            SecurityError::InvalidSessionToken => 401,
            _ => 403,
        };
        send_http_response(
            stream,
            status_code,
            "application/json",
            &format!(r#"{{"error":"{}"}}"#, err),
        );
        return;
    }

    // 1. Real-time Server-Sent Events (SSE) push stream endpoint (Spec §18, Acceptance 3)
    if method == "GET" && path == "/api/events" {
        let mut headers_resp = String::from(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: keep-alive\r\n",
        );
        for (k, v) in SecurityPolicy::response_security_headers() {
            headers_resp.push_str(&format!("{}: {}\r\n", k, v));
        }
        headers_resp.push_str("\r\n");

        if stream.write_all(headers_resp.as_bytes()).is_err() || stream.flush().is_err() {
            return;
        }

        let (tx, rx) = channel::<String>();
        subscribers.lock().push(tx);

        // Stream real-time events to client as they occur
        while let Ok(msg) = rx.recv() {
            if stream.write_all(msg.as_bytes()).is_err() || stream.flush().is_err() {
                break;
            }
        }
        return;
    }

    if method == "GET" && path.starts_with("/api/storage") {
        let view = StorageVisualizer::compute_view(
            500 * 1024 * 1024,
            850 * 1024 * 1024,
            1024 * 1024 * 1024,
        );
        let body_json = serde_json::to_string(&view).unwrap_or_default();
        send_http_response(stream, 200, "application/json", &body_json);
        return;
    }

    if method == "GET" && path.starts_with("/api/trace/") {
        let batch_id_str = path.strip_prefix("/api/trace/").unwrap_or_default();
        if let Ok(b_uuid) = uuid::Uuid::parse_str(batch_id_str) {
            let batch_id = BatchId::from_uuid(b_uuid);
            if let Ok(reader) = coordinator.state_writer().open_reader() {
                if let Ok(trace) =
                    state_store::CausalTraceProjector::query_batch_trace(&reader, batch_id)
                {
                    let timeline = TraceVisualizer::build_timeline(&trace);
                    let body_json = serde_json::to_string(&timeline).unwrap_or_default();
                    send_http_response(stream, 200, "application/json", &body_json);
                    return;
                }
            }
        }
        send_http_response(
            stream,
            404,
            "application/json",
            r#"{"error":"Trace not found"}"#,
        );
        return;
    }

    // Retrieve pending approval details for a batch: strictly requires an authentic registered canonical review artifact (Spec §18)
    if method == "GET" && path.starts_with("/api/approvals/batch/") {
        let batch_id_str = path
            .strip_prefix("/api/approvals/batch/")
            .unwrap_or_default();
        let artifact_opt = artifacts.lock().get(batch_id_str).cloned();
        if let Some(artifact) = artifact_opt {
            let view = ApprovalVisualizer::prepare_view(&artifact, "manifest-digest-live", 3600);
            let body_json = serde_json::to_string(&view).unwrap_or_default();
            send_http_response(stream, 200, "application/json", &body_json);
            return;
        }

        send_http_response(
            stream,
            404,
            "application/json",
            r#"{"error":"Canonical review artifact not found for batch"}"#,
        );
        return;
    }

    // Submit approval through Trusted Control IPC endpoint
    if method == "POST" && path == "/api/approvals/submit" {
        let req_json: Result<ApprovalSubmissionRequest, _> = serde_json::from_slice(&body);
        match req_json {
            Ok(req) => {
                if !req.user_presence_confirmed {
                    send_http_response(
                        stream,
                        400,
                        "application/json",
                        r#"{"error":"User presence proof required"}"#,
                    );
                    return;
                }

                let proj_id = match uuid::Uuid::parse_str(&req.project_id) {
                    Ok(u) => ProjectId::from_uuid(u),
                    Err(_) => {
                        send_http_response(
                            stream,
                            400,
                            "application/json",
                            r#"{"error":"Invalid project_id"}"#,
                        );
                        return;
                    }
                };

                let b_id = match uuid::Uuid::parse_str(&req.batch_id) {
                    Ok(u) => BatchId::from_uuid(u),
                    Err(_) => {
                        send_http_response(
                            stream,
                            400,
                            "application/json",
                            r#"{"error":"Invalid batch_id"}"#,
                        );
                        return;
                    }
                };

                // Retrieve registered authentic canonical review artifact; reject if absent (Spec §18)
                let artifact = {
                    let arts = artifacts.lock();
                    if let Some(art) = arts.get(&req.batch_id) {
                        art.clone()
                    } else {
                        send_http_response(
                            stream,
                            404,
                            "application/json",
                            r#"{"error":"Canonical review artifact not found for batch"}"#,
                        );
                        return;
                    }
                };

                let view = ApprovalVisualizer::prepare_view(&artifact, &req.manifest_digest, 3600);

                let approval = match ApprovalVisualizer::process_approval(
                    &control_client.session_token().principal,
                    &view,
                    &req,
                ) {
                    Ok(a) => a,
                    Err(e) => {
                        send_http_response(
                            stream,
                            400,
                            "application/json",
                            &format!(r#"{{"error":"{}"}}"#, e),
                        );
                        return;
                    }
                };

                // Submit through real Trusted Control IPC endpoint (Spec §18, §21.2)
                match control_client.submit_control_approval(
                    proj_id,
                    b_id,
                    &approval.approval_id,
                    &req.canonical_artifact_digest,
                ) {
                    Ok((op_id, state)) => {
                        let res = serde_json::json!({
                            "status": "APPROVED",
                            "approval_id": approval.approval_id,
                            "operation_id": op_id.to_string(),
                            "operation_state": state,
                            "canonical_artifact_digest": approval.canonical_artifact_digest,
                        });
                        send_http_response(stream, 200, "application/json", &res.to_string());
                    }
                    Err(e) => {
                        send_http_response(
                            stream,
                            500,
                            "application/json",
                            &format!(r#"{{"error":"Control IPC admission failed: {}"}}"#, e),
                        );
                    }
                }
            }
            Err(e) => {
                send_http_response(
                    stream,
                    400,
                    "application/json",
                    &format!(r#"{{"error":"Invalid request payload: {}"}}"#, e),
                );
            }
        }
        return;
    }

    if method == "GET" && path == "/health" {
        send_http_response(stream, 200, "text/plain", "OK");
        return;
    }

    send_http_response(stream, 404, "application/json", r#"{"error":"Not Found"}"#);
}

fn send_http_response(stream: &mut TcpStream, status_code: u16, content_type: &str, body: &str) {
    let status_text = match status_code {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        _ => "Internal Server Error",
    };

    let mut response = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\n",
        status_code,
        status_text,
        content_type,
        body.len()
    );

    // Attach strict security headers (Spec §18, U10)
    for (k, v) in SecurityPolicy::response_security_headers() {
        response.push_str(&format!("{}: {}\r\n", k, v));
    }

    response.push_str("\r\n");
    response.push_str(body);

    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}
