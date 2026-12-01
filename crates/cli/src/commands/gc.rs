#[derive(Debug, clap::Args)]
pub struct GcArgs {
    #[arg(long, default_value = "json")]
    pub format: String,
    #[arg(long)]
    pub control_endpoint: Option<String>,
    #[arg(long, default_value = "control-operator")]
    pub principal: String,
}

impl GcArgs {
    pub fn run(&self) -> Result<(), Box<dyn std::error::Error>> {
        let endpoint = self
            .control_endpoint
            .clone()
            .or_else(|| std::env::var("PORYGON_CONTROL_ENDPOINT").ok())
            .unwrap_or_else(crate::commands::project::default_control_endpoint);
        let client = crate::client::ControlClient::new(&endpoint, &self.principal);
        let summary = client.run_gc()?;
        if self.format.eq_ignore_ascii_case("json") {
            println!("{}", serde_json::to_string_pretty(&summary)?);
        } else {
            let headers = ["METRIC", "VALUE"];
            let rows = vec![
                vec![
                    "Temp blobs cleaned".to_string(),
                    summary.temp_blobs_cleaned.to_string(),
                ],
                vec![
                    "Unreferenced blobs removed".to_string(),
                    summary.unreferenced_blobs_removed.to_string(),
                ],
                vec![
                    "Reclaimed bytes".to_string(),
                    summary.reclaimed_bytes.to_string(),
                ],
                vec![
                    "Remaining blobs".to_string(),
                    summary.remaining_blobs.to_string(),
                ],
                vec![
                    "Remaining bytes".to_string(),
                    summary.remaining_bytes.to_string(),
                ],
            ];
            println!("{}", crate::render::render_table(&headers, &rows));
        }
        Ok(())
    }
}
