#![forbid(unsafe_code)]
#![doc = "Binary entry point for the r2rtc gateway."]

use std::io::Write as _;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let selection = match select_startup(std::env::args_os())? {
        StartupAction::Version => {
            writeln!(std::io::stdout().lock(), "{}", version_text())?;
            return Ok(());
        }
        StartupAction::Run(selection) => selection,
    };
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .with_target(false)
        .try_init()?;
    let config = match selection {
        ConfigSelection::Default => r2rtc::gateway::GatewayConfig::load_default().await?,
        ConfigSelection::Absolute(path) => {
            r2rtc::gateway::GatewayConfig::load_absolute(&path).await?
        }
    };
    let gateway = r2rtc::gateway::Gateway::bind(config).await?;
    gateway.shutdown_on_signal().await?;
    Ok(())
}

include!("startup.rs");
