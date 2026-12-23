use anyhow::{ensure, Context};
use relayd::{web, Kernel};
use std::{net::SocketAddr, path::PathBuf};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    #[cfg(unix)]
    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    #[cfg(unix)]
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let stop = async move {
        #[cfg(unix)]
        tokio::select! {
            signal = interrupt.recv() => { signal.context("SIGINT stream closed")?; }
            signal = terminate.recv() => { signal.context("SIGTERM stream closed")?; }
        }
        #[cfg(not(unix))]
        tokio::signal::ctrl_c().await?;
        anyhow::Ok(())
    };
    tokio::pin!(stop);
    let directory = std::env::var("RELAY_DATA_DIR").unwrap_or_else(|_| "relay-data".into());
    let address = std::env::var("RELAY_LISTEN").unwrap_or_else(|_| "127.0.0.1:3000".into());
    let plugins = match std::env::var_os("RELAY_PLUGIN_DIR") {
        Some(path) => PathBuf::from(path),
        None => std::env::current_exe()
            .context("locate relayd executable")?
            .parent()
            .context("relayd executable has no parent directory")?
            .join("plugins"),
    };
    let address = match address.parse::<SocketAddr>() {
        Ok(address) => address,
        Err(_) => tokio::select! {
            biased;
            result = &mut stop => { result?; return Ok(()); }
            result = tokio::net::lookup_host(&address) => {
                result?.next().context("RELAY_LISTEN resolved to no addresses")?
            }
        },
    };
    ensure!(
        address.ip().is_loopback(),
        "RELAY_LISTEN must use a loopback address; remote binding is not supported"
    );
    let initialization = Kernel::open(directory, plugins);
    tokio::pin!(initialization);
    let kernel = tokio::select! {
        biased;
        result = &mut stop => {
            let kernel = initialization.await?;
            kernel.shutdown().await;
            result?;
            return Ok(());
        }
        result = &mut initialization => result?,
    };
    let server = poem::Server::new(poem::listener::TcpListener::bind(address));
    tokio::select! {
        biased;
        result=&mut stop=>{kernel.shutdown().await;result?;},
        result=server.run(web::app(kernel.clone()))=>{kernel.shutdown().await;result?;},
    }
    Ok(())
}
