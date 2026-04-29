use anyhow::Result;
use clap::Parser;
use log::info;

mod config;
mod job_manager;
mod mining;
mod protocol;
mod rpc;
mod server;
mod session;

/// Stratum V1 Solo Mining Server for SHA-256 coins.
#[derive(Parser, Debug)]
#[command(name = "stratum-solo", version, about)]
struct Args {
    /// Path to configuration file
    #[arg(short, long, default_value = "config.toml")]
    config: String,
}

#[tokio::main]
async fn main() -> Result<()> {
    // Logging: RUST_LOG env var or default to "info"
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("info"),
    )
    .format_timestamp_secs()
    .init();

    let args = Args::parse();

    info!("╔══════════════════════════════════════════════╗");
    info!("║   Stratum V1 Solo Mining Server  v1.0.0      ║");
    info!("║   SHA-256 coins — Bitcoin-compatible         ║");
    info!("╚══════════════════════════════════════════════╝");

    let config = config::Config::load(&args.config)?;
    info!("Config loaded from '{}'", args.config);

    let srv = server::StratumServer::new(config).await?;
    srv.run().await
}
