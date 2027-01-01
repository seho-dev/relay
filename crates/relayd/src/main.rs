use anyhow::Context;
use relayd::{web, Kernel, RuntimeConfig};
use std::path::PathBuf;

fn main() -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let stopped_before_initialization = runtime.block_on(run())?;
    if stopped_before_initialization {
        // The OS DNS lookup can outlive the dropped future.
        runtime.shutdown_background();
    }
    Ok(())
}

async fn run() -> anyhow::Result<bool> {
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
    let plugins = match std::env::var_os("RELAY_PLUGIN_DIR") {
        Some(path) => PathBuf::from(path),
        None => std::env::current_exe()
            .context("locate relayd executable")?
            .parent()
            .context("relayd executable has no parent directory")?
            .join("plugins"),
    };
    let mut config = RuntimeConfig::from_env()?;
    tokio::select! {
        biased;
        result = &mut stop => { result?; return Ok(true); }
        result = config.resolve_listen_override() => result?,
    }
    let initialization = Kernel::open_with_config(directory, plugins, config);
    tokio::pin!(initialization);
    let kernel = tokio::select! {
        biased;
        result = &mut stop => {
            let kernel = initialization.await?;
            kernel.shutdown().await;
            result?;
            return Ok(false);
        }
        result = &mut initialization => result?,
    };
    let address = kernel.effective_listen_addr();
    let server = poem::Server::new(poem::listener::TcpListener::bind(address));
    let web_install = tokio::spawn(kernel.clone().prepare_web_ui());
    let result = tokio::select! {
        biased;
        result = &mut stop => result,
        result = server.run(web::app(kernel.clone())) => result.map_err(Into::into),
    };
    web_install.abort();
    let _ = web_install.await;
    kernel.shutdown().await;
    result?;
    Ok(false)
}
