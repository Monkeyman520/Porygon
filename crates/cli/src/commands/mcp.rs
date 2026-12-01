use clap::{Args, Subcommand, ValueEnum};
use config::merger::resolve_config;
use config::schema::CliOptions;
use mcp_adapter::client::AgentClient;
use std::env;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum McpClientType {
    ClaudeDesktop,
    Cursor,
    Zed,
}

#[derive(Debug, Args)]
pub struct McpArgs {
    #[command(subcommand)]
    pub command: McpSubcommand,
}

#[derive(Debug, Subcommand)]
pub enum McpSubcommand {
    /// Serve the Model Context Protocol (MCP) server over standard I/O
    Serve {
        /// Explicit project root directory
        #[arg(long)]
        project_root: Option<PathBuf>,

        /// Daemon Agent IPC endpoint path
        #[arg(long)]
        endpoint: Option<String>,

        /// Operator principal
        #[arg(long)]
        principal: Option<String>,
    },

    /// Print ready-to-use JSON configuration snippet for MCP host clients
    PrintConfig {
        /// Target MCP client application
        #[arg(short, long, value_enum, default_value = "claude-desktop")]
        client: McpClientType,

        /// Explicit project root directory (defaults to current directory or detected Git root)
        #[arg(long)]
        project_root: Option<PathBuf>,
    },
}

impl McpArgs {
    pub fn run(&self) -> Result<(), Box<dyn std::error::Error>> {
        match &self.command {
            McpSubcommand::Serve {
                project_root,
                endpoint,
                principal,
            } => {
                if let Some(root) = &project_root {
                    if !root.is_dir() {
                        eprintln!(
                            "[mcp-adapter] Error: Specified project root does not exist or is not a directory: {}",
                            root.display()
                        );
                        std::process::exit(1);
                    }
                }
                let cli_opts = CliOptions {
                    daemon_endpoint: endpoint.clone(),
                    operator_principal: principal.clone(),
                    project_root: project_root.clone(),
                    project_id: None,
                    workspace_id: None,
                    allowed_tools: None,
                };

                let resolved = resolve_config(&cli_opts, project_root.as_deref())?;

                let project_id = match resolved.project_id {
                    Some(id) => id,
                    None => {
                        eprintln!(
                            "[mcp-adapter] Error: No authoritative project_id found. Please register this workspace with 'porygon project register' before running MCP."
                        );
                        std::process::exit(1);
                    }
                };

                let client = AgentClient::new(
                    resolved.daemon_endpoint,
                    resolved.operator_principal,
                    project_id,
                    resolved.workspace_id,
                );

                mcp_adapter::run_stdio_server(client, None)?;
                Ok(())
            }
            McpSubcommand::PrintConfig {
                client,
                project_root,
            } => {
                let current = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
                let target = project_root
                    .clone()
                    .unwrap_or_else(|| config::find_project_root(&current).unwrap_or(current));

                let json_config = generate_client_config(*client, &target)?;
                println!("{}", serde_json::to_string_pretty(&json_config)?);
                Ok(())
            }
        }
    }
}

/// Generates the client configuration JSON for an MCP host (Claude Desktop, Cursor, Zed)
/// using an explicit or detected project root. Validates that the directory exists and canonicalizes it.
pub fn generate_client_config(
    client: McpClientType,
    project_root: &Path,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    if !project_root.is_dir() {
        return Err(format!(
            "Specified project root does not exist or is not a directory: {}",
            project_root.display()
        )
        .into());
    }

    let canonical = project_root.canonicalize().map_err(|e| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!(
                "Failed to resolve project root '{}': {}",
                project_root.display(),
                e
            ),
        )
    })?;

    let mut canonical_str = canonical.to_string_lossy().to_string();
    if let Some(stripped) = canonical_str.strip_prefix(r"\\?\") {
        canonical_str = stripped.to_string();
    }

    let json_config = match client {
        McpClientType::ClaudeDesktop => serde_json::json!({
            "mcpServers": {
                "porygon": {
                    "command": "porygon",
                    "args": ["mcp", "serve", "--project-root", canonical_str],
                    "cwd": canonical_str
                }
            }
        }),
        McpClientType::Cursor => serde_json::json!({
            "mcpServers": {
                "porygon": {
                    "command": "porygon",
                    "args": ["mcp", "serve", "--project-root", canonical_str],
                    "cwd": canonical_str
                }
            }
        }),
        McpClientType::Zed => serde_json::json!({
            "context_servers": [
                {
                    "id": "porygon",
                    "command": {
                        "path": "porygon",
                        "args": ["mcp", "serve", "--project-root", canonical_str]
                    },
                    "working_directory": canonical_str
                }
            ]
        }),
    };

    Ok(json_config)
}
