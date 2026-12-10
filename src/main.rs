use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use fivem_origin::{AppState, Config, admin_router, media_serve, router};
use tokio::sync::watch;
use tracing_subscriber::EnvFilter;

const CONFIG_ENV: &str = "FIVEM_ORIGIN_CONFIG";

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    match args.first().map(String::as_str) {
        Some("healthcheck") => {
            let url = args
                .get(1)
                .cloned()
                .unwrap_or_else(|| "http://127.0.0.1:8880/healthz".into());
            runtime.block_on(healthcheck(&url))
        }
        Some("serve-media") => {
            let mut root = PathBuf::from("/home/fxserver/media");
            let mut listen: SocketAddr = "10.0.0.70:8882".parse().unwrap();
            let mut i = 1usize;
            while i < args.len() {
                match args[i].as_str() {
                    "--root" => {
                        root = PathBuf::from(args.get(i + 1).context("--root needs a path")?);
                        i += 2;
                    }
                    "--listen" => {
                        listen = args
                            .get(i + 1)
                            .context("--listen needs an address")?
                            .parse()
                            .context("invalid --listen address")?;
                        i += 2;
                    }
                    other => anyhow::bail!("unknown serve-media argument: {other}"),
                }
            }
            runtime.block_on(async {
                tracing_subscriber::fmt()
                    .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stdout()))
                    .with_env_filter(
                        EnvFilter::try_from_default_env()
                            .unwrap_or_else(|_| EnvFilter::new("info")),
                    )
                    .init();
                media_serve::run(root, listen).await
            })
        }
        _ => runtime.block_on(serve(args.first().cloned())),
    }
}

async fn healthcheck(url: &str) -> Result<()> {
    let resp = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()?
        .get(url)
        .send()
        .await?;
    if !resp.status().is_success() {
        anyhow::bail!("healthcheck returned {}", resp.status());
    }
    Ok(())
}

async fn serve(config_arg: Option<String>) -> Result<()> {
    tracing_subscriber::fmt()
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stdout()))
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let config_path = config_arg.or_else(|| std::env::var(CONFIG_ENV).ok());
    let config = Config::load(config_path.as_deref())?;

    if config.guard.verify_hash.is_some() {
        tracing::warn!("guard.verify_hash is ignored, remove it from the config");
    }

    let listen = config.listen;
    let admin_listen = config.admin_listen;
    tracing::info!(
        %listen,
        admin = ?admin_listen,
        upstream = %config.upstream,
        prefix = %config.path_prefix,
        media = config.media.enabled,
        media_upstream = %config.media.upstream,
        cache = config.cache.enabled,
        cache_dir = %config.cache.dir.display(),
        cloudflare_purge = ?config.cloudflare.mode,
        "starting"
    );

    let state = Arc::new(AppState::new(config)?);
    let (stop_tx, stop_rx) = watch::channel(false);

    let main_server = spawn_server(listen, router(state.clone()), stop_rx.clone()).await?;
    let admin_server = match admin_listen {
        Some(addr) => Some(spawn_server(addr, admin_router(state.clone()), stop_rx.clone()).await?),
        None => None,
    };

    shutdown_signal().await;
    tracing::info!("shutting down");
    let _ = stop_tx.send(true);
    main_server.await??;
    if let Some(admin) = admin_server {
        admin.await??;
    }
    tracing::info!("stopped");
    Ok(())
}

async fn spawn_server(
    addr: SocketAddr,
    app: axum::Router,
    mut stop: watch::Receiver<bool>,
) -> Result<tokio::task::JoinHandle<std::io::Result<()>>> {
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("binding {addr}"))?;
    Ok(tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(async move {
            let _ = stop.wait_for(|v| *v).await;
        })
        .await
    }))
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    let term = async {
        if let Ok(mut s) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            s.recv().await;
        }
    };
    tokio::select! {
        _ = ctrl_c => {},
        _ = term => {},
    }
}
