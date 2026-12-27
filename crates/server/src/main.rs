use std::io::IsTerminal;

use clap::Parser;
use knightsaber_server::{Config, check_health, hide_panic_messages, run};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::filter::LevelFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_ansi(std::io::stdout().is_terminal())
        .with_env_filter(
            EnvFilter::builder()
                .with_default_directive(LevelFilter::INFO.into())
                .from_env_lossy(),
        )
        .init();
    hide_panic_messages();
    let config = Config::parse();
    if config.health {
        return check_health(config.listen_addr).await;
    }
    run(config).await
}
