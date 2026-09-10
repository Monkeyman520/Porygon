use clap::{Parser, Subcommand};
use cli::commands::{McpArgs, ProjectArgs, QueryArgs};

#[derive(Parser)]
#[command(
    name = "porygon",
    about = "Unified Durable Tool Runtime CLI (Spec 0001, ADR 0001, T0021)",
    version
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Workspace project registration and management
    Project(ProjectArgs),
    /// Model Context Protocol (MCP) server and client configuration
    Mcp(McpArgs),
    /// Query operational causal traces and batch state
    Query(QueryArgs),
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    match cli.command {
        Commands::Project(args) => args.run()?,
        Commands::Mcp(args) => args.run()?,
        Commands::Query(args) => args.run()?,
    }
    Ok(())
}
