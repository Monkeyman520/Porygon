use clap::Parser;
use config::{CliOptions, resolve_config};
use daemon::{DaemonRunOptions, run_daemon};
use std::path::PathBuf;

#[derive(Debug, Parser)]
#[command(
    name = "porygon-daemon",
    about = "Porygon Unified Durable Tool Runtime background daemon",
    version
)]
struct DaemonCli {
    /// Agent IPC endpoint path (Unix socket or Windows named pipe)
    #[arg(long)]
    agent_endpoint: Option<String>,
    /// Trusted Control IPC endpoint path (Unix socket or Windows named pipe)
    #[arg(long)]
    control_endpoint: Option<String>,
    /// Durable daemon data directory (holds state.db, blobs/, audit.anchor, keys)
    #[arg(long)]
    data_dir: Option<PathBuf>,
    /// Storage quota hard limit in bytes
    #[arg(long)]
    quota_bytes: Option<u64>,
    /// Minimum physical recovery reserve in bytes
    #[arg(long)]
    recovery_reserve_bytes: Option<u64>,
    /// Background worker concurrency
    #[arg(long)]
    worker_concurrency: Option<usize>,
    /// Optional readiness marker file written once startup reconciliation and IPC bind complete
    #[arg(long)]
    ready_file: Option<PathBuf>,
    /// Optional shutdown trigger file (creating this file triggers graceful shutdown)
    #[arg(long)]
    shutdown_file: Option<PathBuf>,
    /// Accepted for service-manager compatibility (Windows Run key / systemd)
    #[arg(long, default_value_t = false)]
    background: bool,
    /// Accepted for Windows service-manager compatibility
    #[arg(long, default_value_t = false)]
    no_console: bool,
}

fn main() {
    let args = DaemonCli::parse();
    let cli_opts = CliOptions {
        daemon_endpoint: args.agent_endpoint,
        control_endpoint: args.control_endpoint,
        data_dir: args.data_dir,
        quota_bytes: args.quota_bytes,
        recovery_reserve_bytes: args.recovery_reserve_bytes,
        worker_concurrency: args.worker_concurrency,
        ..Default::default()
    };

    let resolved = match resolve_config(&cli_opts, None) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[porygon-daemon] configuration error: {e}");
            std::process::exit(1);
        }
    };

    let mut run_opts = DaemonRunOptions::from_resolved(&resolved);
    run_opts.ready_file = args.ready_file;
    run_opts.shutdown_file = args.shutdown_file;

    if let Err(e) = run_daemon(run_opts) {
        eprintln!("[porygon-daemon] fatal error: {e}");
        std::process::exit(1);
    }
}
