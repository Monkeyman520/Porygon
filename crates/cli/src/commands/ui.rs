use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, clap::Args)]
pub struct UiArgs {
    /// Local loopback TCP port to bind (0 selects an available ephemeral port)
    #[arg(long, default_value_t = 0)]
    pub port: u16,
    /// Optional explicit UI CSRF/session token (auto-generated if omitted)
    #[arg(long)]
    pub token: Option<String>,
    /// Control IPC endpoint path
    #[arg(long)]
    pub control_endpoint: Option<String>,
    /// Operator principal name
    #[arg(long, default_value = "control-operator")]
    pub principal: String,
    /// Optional duration in seconds to serve before exiting (0 = run until Ctrl+C)
    #[arg(long, default_value_t = 0)]
    pub max_seconds: u64,
}

impl UiArgs {
    pub fn run(&self) -> Result<(), Box<dyn std::error::Error>> {
        let endpoint = self
            .control_endpoint
            .clone()
            .or_else(|| std::env::var("PORYGON_CONTROL_ENDPOINT").ok())
            .unwrap_or_else(crate::commands::project::default_control_endpoint);
        let token = self
            .token
            .clone()
            .unwrap_or_else(|| format!("ui-tok-{}", uuid::Uuid::now_v7()));

        let client = Arc::new(daemon::ipc::ControlClient::new(&endpoint, &self.principal));
        let mut server = control_ui::ControlUiServer::new_on_port(client, &token, self.port)?;
        let bound_port = server.port();
        server.start()?;

        println!(
            "{}",
            serde_json::json!({
                "url": format!("http://127.0.0.1:{bound_port}"),
                "port": bound_port,
                "session_token": token,
                "control_endpoint": endpoint,
            })
        );

        let stop = Arc::new(AtomicBool::new(false));
        let start = std::time::Instant::now();
        if self.max_seconds > 0 {
            let limit = std::time::Duration::from_secs(self.max_seconds);
            while start.elapsed() < limit && !stop.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        } else {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            rt.block_on(async {
                let _ = tokio::signal::ctrl_c().await;
            });
        }

        server.stop();
        Ok(())
    }
}
