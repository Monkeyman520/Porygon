use config::{CliOptions, resolve_config};
use daemon::{DaemonRunOptions, run_daemon};
use std::path::PathBuf;

#[derive(Debug, clap::Args)]
pub struct DaemonArgs {
    #[command(subcommand)]
    pub command: DaemonSubcommand,
}

#[derive(Debug, clap::Subcommand)]
pub enum DaemonSubcommand {
    /// Run the Porygon daemon in the foreground (shares runtime core with porygon-daemon)
    Run {
        #[arg(long)]
        agent_endpoint: Option<String>,
        #[arg(long)]
        control_endpoint: Option<String>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        quota_bytes: Option<u64>,
        #[arg(long)]
        recovery_reserve_bytes: Option<u64>,
        #[arg(long)]
        worker_concurrency: Option<usize>,
        #[arg(long)]
        ready_file: Option<PathBuf>,
        #[arg(long)]
        shutdown_file: Option<PathBuf>,
    },
}

impl DaemonArgs {
    pub fn run(&self) -> Result<(), Box<dyn std::error::Error>> {
        match &self.command {
            DaemonSubcommand::Run {
                agent_endpoint,
                control_endpoint,
                data_dir,
                quota_bytes,
                recovery_reserve_bytes,
                worker_concurrency,
                ready_file,
                shutdown_file,
            } => {
                let cli_opts = CliOptions {
                    daemon_endpoint: agent_endpoint.clone(),
                    control_endpoint: control_endpoint.clone(),
                    data_dir: data_dir.clone(),
                    quota_bytes: *quota_bytes,
                    recovery_reserve_bytes: *recovery_reserve_bytes,
                    worker_concurrency: *worker_concurrency,
                    ..Default::default()
                };
                let resolved = resolve_config(&cli_opts, None)?;
                let mut opts = DaemonRunOptions::from_resolved(&resolved);
                opts.ready_file = ready_file.clone();
                opts.shutdown_file = shutdown_file.clone();
                run_daemon(opts)?;
                Ok(())
            }
        }
    }
}
