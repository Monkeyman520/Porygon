use crate::service::installer::{ServiceInstaller, ServiceStatus};
use std::path::PathBuf;

#[derive(Debug, clap::Args)]
pub struct ServiceArgs {
    #[command(subcommand)]
    pub command: ServiceSubcommand,
}

#[derive(Debug, clap::Subcommand)]
pub enum ServiceSubcommand {
    /// Install per-user background daemon service (targeting porygon-daemon)
    Install {
        #[arg(long)]
        daemon_bin: Option<PathBuf>,
        #[arg(long)]
        working_dir: Option<PathBuf>,
    },
    /// Uninstall per-user background daemon service
    Uninstall,
    /// Show daemon service installation status
    Status,
    /// Start the daemon service in the background
    Start {
        #[arg(long)]
        daemon_bin: Option<PathBuf>,
    },
    /// Stop the daemon service (platform service manager)
    Stop,
}

fn resolve_home_dir() -> Result<PathBuf, Box<dyn std::error::Error>> {
    if let Ok(h) = std::env::var("HOME") {
        return Ok(PathBuf::from(h));
    }
    if let Ok(p) = std::env::var("USERPROFILE") {
        return Ok(PathBuf::from(p));
    }
    Ok(std::env::current_dir()?)
}

fn resolve_daemon_bin(explicit: Option<&PathBuf>) -> PathBuf {
    if let Some(p) = explicit {
        return p.clone();
    }
    if let Ok(exe) = std::env::current_exe() {
        let bin_name = if cfg!(windows) {
            "porygon-daemon.exe"
        } else {
            "porygon-daemon"
        };
        let sibling = exe.with_file_name(bin_name);
        if sibling.exists() {
            return sibling;
        }
    }
    PathBuf::from(if cfg!(windows) {
        "porygon-daemon.exe"
    } else {
        "porygon-daemon"
    })
}

impl ServiceArgs {
    pub fn run(&self) -> Result<(), Box<dyn std::error::Error>> {
        let home = resolve_home_dir()?;
        match &self.command {
            ServiceSubcommand::Install {
                daemon_bin,
                working_dir,
            } => {
                let bin = resolve_daemon_bin(daemon_bin.as_ref());
                let cwd = match working_dir {
                    Some(d) => d.clone(),
                    None => std::env::current_dir()?,
                };
                let installed = ServiceInstaller::install(&home, &bin, &cwd)?;
                println!(
                    "Installed Porygon daemon service at {}",
                    installed.display()
                );
                Ok(())
            }
            ServiceSubcommand::Uninstall => {
                ServiceInstaller::uninstall(&home)?;
                println!("Uninstalled Porygon daemon service");
                Ok(())
            }
            ServiceSubcommand::Status => {
                let st: ServiceStatus = ServiceInstaller::status(&home);
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({ "status": st }))?
                );
                Ok(())
            }
            ServiceSubcommand::Start { daemon_bin } => {
                let bin = resolve_daemon_bin(daemon_bin.as_ref());
                let child = std::process::Command::new(&bin)
                    .arg("--background")
                    .arg("--no-console")
                    .spawn()?;
                println!("Started porygon-daemon (pid {})", child.id());
                Ok(())
            }
            ServiceSubcommand::Stop => {
                #[cfg(unix)]
                {
                    let _ = std::process::Command::new("systemctl")
                        .args(["--user", "stop", "porygon.service"])
                        .status();
                }
                println!("Requested stop for Porygon daemon service");
                Ok(())
            }
        }
    }
}
