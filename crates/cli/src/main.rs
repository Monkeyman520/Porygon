use clap::{Parser, Subcommand};
use cli::commands::{
    ApprovalArgs, BackupArgs, DaemonArgs, GcArgs, McpArgs, ProjectArgs, QueryArgs, RevealArgs,
    ServiceArgs, UiArgs,
};

#[derive(Parser)]
#[command(name = "porygon", about = "Unified Durable Tool Runtime CLI", version)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Run the Porygon background daemon
    Daemon(DaemonArgs),
    /// Workspace project registration and management
    Project(ProjectArgs),
    /// Model Context Protocol (MCP) server and client configuration
    Mcp(McpArgs),
    /// Query operational causal traces and batch state
    Query(QueryArgs),
    /// Human approval and workspace batch publication
    Approval(ApprovalArgs),
    /// Point-in-time signed backup, verification, and offline restore
    Backup(BackupArgs),
    /// Audited secret reveal with fresh user presence confirmation
    Reveal(RevealArgs),
    /// Per-user background daemon service management
    Service(ServiceArgs),
    /// Launch local sandboxed Control UI server
    Ui(UiArgs),
    /// Run explicit user-directed garbage collection
    Gc(GcArgs),
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    match cli.command {
        Commands::Daemon(args) => args.run()?,
        Commands::Project(args) => args.run()?,
        Commands::Mcp(args) => args.run()?,
        Commands::Query(args) => args.run()?,
        Commands::Approval(args) => args.run()?,
        Commands::Backup(args) => args.run()?,
        Commands::Reveal(args) => args.run()?,
        Commands::Service(args) => args.run()?,
        Commands::Ui(args) => args.run()?,
        Commands::Gc(args) => args.run()?,
    }
    Ok(())
}
