use relayd::{web, Kernel, Registry};
use std::sync::Arc;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let registry: Registry = [(
        "demo".into(),
        Arc::new(relay_plugin_demo::DemoPlugin::default()) as Arc<dyn relay_sdk::RelayPlugin>,
    )]
    .into_iter()
    .collect();
    let directory = std::env::var("RELAY_DATA_DIR").unwrap_or_else(|_| "relay-data".into());
    let address = std::env::var("RELAY_LISTEN").unwrap_or_else(|_| "127.0.0.1:3000".into());
    let kernel = Kernel::open(directory, registry).await?;
    poem::Server::new(poem::listener::TcpListener::bind(address))
        .run(web::app(kernel))
        .await?;
    Ok(())
}
