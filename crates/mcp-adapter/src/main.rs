use config::merger::resolve_config;
use config::schema::CliOptions;
use mcp_adapter::client::AgentClient;
use std::env;
use std::io;
use std::path::PathBuf;

fn main() -> io::Result<()> {
    // Parse arguments: --project-root <path>, --endpoint <path>, --principal <name>
    let mut args = env::args().skip(1);
    let mut project_root = None;
    let mut endpoint = None;
    let mut principal = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--project-root" => {
                project_root = args.next().map(PathBuf::from);
            }
            "--endpoint" => {
                endpoint = args.next();
            }
            "--principal" => {
                principal = args.next();
            }
            "-h" | "--help" => {
                eprintln!(
                    "Usage: mcp-adapter [--project-root <path>] [--endpoint <path>] [--principal <name>]"
                );
                return Ok(());
            }
            _ => {}
        }
    }

    let cli_opts = CliOptions {
        daemon_endpoint: endpoint,
        operator_principal: principal,
        project_root: project_root.clone(),
        project_id: None,
        workspace_id: None,
        allowed_tools: None,
    };

    let resolved = resolve_config(&cli_opts, project_root.as_deref()).map_err(|e| {
        eprintln!("[mcp-adapter] Configuration error: {e}");
        io::Error::new(io::ErrorKind::InvalidInput, e.to_string())
    })?;

    let project_id = match resolved.project_id {
        Some(id) => id,
        None => {
            eprintln!(
                "[mcp-adapter] Error: No project_id found in local configuration. Run 'porygon project register' to register this workspace."
            );
            std::process::exit(1);
        }
    };

    let batch_id = env::var("BATCH_ID")
        .ok()
        .and_then(|s| uuid::Uuid::parse_str(&s).ok())
        .map(domain::BatchId::from_uuid);

    eprintln!(
        "[mcp-adapter] starting stdio loop, connecting to endpoint '{}' for project '{}'",
        resolved.daemon_endpoint, project_id
    );

    let client = AgentClient::new(
        resolved.daemon_endpoint,
        resolved.operator_principal,
        project_id,
        resolved.workspace_id,
    );

    mcp_adapter::run_stdio_server(client, batch_id)
}
