//! The aqt-health server process.

mod config;
mod server;
mod telemetry;

use aqt_api::HEALTH_PATH;
use clap::{Parser, Subcommand};
use tracing::error;

use crate::config::{Config, port_from_env};

#[derive(Parser)]
#[command(
    name = "aqt-health",
    version,
    about = "Personal health data server. Environment variables configure it."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the API server
    Serve,
    /// Succeed when the server on this machine answers
    Healthcheck,
    /// Print the OpenAPI document
    Openapi,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    match Cli::parse().command {
        Command::Serve => {
            let config = Config::from_env()?;
            let telemetry = telemetry::start(&config)?;
            let served = server::serve(config)
                .await
                .inspect_err(|cause| error!(error = format!("{cause:#}"), "server_failed"));
            tokio::task::spawn_blocking(|| telemetry.flush()).await?;
            served
        }
        Command::Healthcheck => {
            let url = format!("http://127.0.0.1:{}{HEALTH_PATH}", port_from_env()?);
            reqwest::get(url).await?.error_for_status()?;
            Ok(())
        }
        Command::Openapi => {
            println!("{}", aqt_api::document().to_pretty_json()?);
            Ok(())
        }
    }
}
