use std::io;

pub mod capabilities;
pub mod client;
pub mod protocol;
pub mod server;
pub mod tools;

/// Runs the MCP stdio loop reading JSON-RPC requests from stdin and writing responses to stdout.
pub fn run_stdio_server(
    client: client::AgentClient,
    batch_id: Option<domain::BatchId>,
) -> io::Result<()> {
    let mut server = server::McpStdioServer::new(client);
    if let Some(b) = batch_id {
        server = server.with_batch(b);
    }
    let stdin = io::stdin();
    let stdout = io::stdout();
    server.run_stdio(stdin.lock(), stdout.lock())
}
