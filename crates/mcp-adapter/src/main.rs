use domain::{BatchId, ProjectId, WorkspaceId};
use mcp_adapter::client::AgentClient;
use mcp_adapter::server::McpStdioServer;
use std::env;
use std::io;

fn main() -> io::Result<()> {
    // Collect runtime configuration from environment or CLI flags
    let endpoint_path = env::var("DAEMON_AGENT_ENDPOINT")
        .unwrap_or_else(|_| {
            #[cfg(windows)]
            {
                r"\\.\pipe\porygon_agent_default".to_string()
            }
            #[cfg(unix)]
            {
                "/tmp/porygon_agent_default.sock".to_string()
            }
        });

    let operator_principal = env::var("AGENT_PRINCIPAL").unwrap_or_else(|_| "mcp-agent".to_string());

    let project_id = env::var("PROJECT_ID")
        .ok()
        .and_then(|s| uuid::Uuid::parse_str(&s).ok())
        .map(ProjectId::from_uuid)
        .unwrap_or_else(ProjectId::new_v7);

    let workspace_id = env::var("WORKSPACE_ID")
        .ok()
        .and_then(|s| uuid::Uuid::parse_str(&s).ok())
        .map(WorkspaceId::from_uuid);

    let batch_id = env::var("BATCH_ID")
        .ok()
        .and_then(|s| uuid::Uuid::parse_str(&s).ok())
        .map(BatchId::from_uuid);

    eprintln!("[mcp-adapter] starting stdio loop, connecting to endpoint '{endpoint_path}'");

    let client = AgentClient::new(endpoint_path, operator_principal, project_id, workspace_id);
    let mut server = McpStdioServer::new(client);

    if let Some(b) = batch_id {
        server = server.with_batch(b);
    }

    let stdin = io::stdin();
    let stdout = io::stdout();

    server.run_stdio(stdin.lock(), stdout.lock())
}
