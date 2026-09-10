use clap::{Args, Subcommand};
use daemon::ipc::client::ControlClient;
use std::env;
use std::fs;
use std::io;
use std::path::PathBuf;

pub use config::default_control_endpoint;

#[derive(Debug, Args)]
pub struct ProjectArgs {
    #[command(subcommand)]
    pub command: ProjectSubcommand,
}

#[derive(Debug, Subcommand)]
pub enum ProjectSubcommand {
    /// Register a workspace project with the daemon and write .porygon/config.toml
    Register {
        /// Target workspace directory (defaults to current working directory)
        path: Option<PathBuf>,

        /// Logical project name (defaults to directory name)
        #[arg(short, long)]
        name: Option<String>,

        /// Control IPC endpoint path
        #[arg(long)]
        control_endpoint: Option<String>,

        /// Operator principal name
        #[arg(long, default_value = "control-operator")]
        principal: String,
    },
}

impl ProjectArgs {
    pub fn run(&self) -> Result<(), Box<dyn std::error::Error>> {
        match &self.command {
            ProjectSubcommand::Register {
                path,
                name,
                control_endpoint,
                principal,
            } => {
                let target = path
                    .clone()
                    .unwrap_or_else(|| env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));

                let canonical_target = target.canonicalize().map_err(|e| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("{}: {}", target.display(), e),
                    )
                })?;

                let endpoint = control_endpoint
                    .clone()
                    .or_else(|| env::var("PORYGON_CONTROL_ENDPOINT").ok())
                    .unwrap_or_else(config::default_control_endpoint);

                let client = ControlClient::new(&endpoint, principal);

                let project_name = name.clone().unwrap_or_else(|| {
                    canonical_target
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("project")
                        .to_string()
                });

                println!("Connecting to daemon control endpoint '{endpoint}'...");
                let reg = client.register_project(Some(&project_name), &canonical_target)?;

                // Write .porygon/config.toml
                let porygon_dir = canonical_target.join(".porygon");
                fs::create_dir_all(&porygon_dir)?;
                let config_path = porygon_dir.join("config.toml");
                let project_config = config::schema::ProjectConfig {
                    project: Some(config::schema::ProjectMetaConfig {
                        id: Some(reg.project_id.into_inner()),
                        name: Some(project_name.clone()),
                    }),
                    mcp: None,
                };

                let toml_string = toml::to_string_pretty(&project_config)?;
                fs::write(&config_path, toml_string)?;

                println!("Successfully registered workspace project!");
                println!("  Project ID:      {}", reg.project_id);
                println!("  Workspace ID:    {}", reg.workspace_id);
                println!("  Canonical Root:  {}", reg.canonical_root.display());
                println!("  Volume ID:       {}", reg.volume_id);
                println!("  Security Grade:  {}", reg.security_grade);
                println!("  Git Commit:      {}", reg.git_head_commit);
                println!("  Config File:     {}", config_path.display());

                Ok(())
            }
        }
    }
}
