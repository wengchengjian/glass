//! Control-plane binary (`glass-master`) hosting REST/SSE APIs, multiplexed host WebSockets, and scheduling.

use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use clap::Parser;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tracing::info;

use glass_core::config::validate_master_startup;
use glass_master::backup::spawn_backup_timer;
use glass_master::release_watch;
use glass_master::retention::spawn_retention_timer;
use glass_master::routes::{build_machine_router, build_router};
use glass_master::scheduler::spawn_scheduler;
use glass_master::state::{MasterState, spawn_telemetry_flusher};

mod cli;

use cli::{Cli, ServeArgs, load_config};

#[tokio::main]
async fn main() -> Result<()> {
    Cli::parse().run().await
}

fn init_tracing() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
}

async fn serve(args: ServeArgs) -> Result<()> {
    let mut cfg = load_config(&args.config)?;
    if let Some(bind) = args.bind {
        cfg.master.bind_addr = bind;
    }
    validate_master_startup(&cfg, args.dev).map_err(anyhow::Error::msg)?;

    let catalog = Arc::new(
        glass_core::db_sea::SeaCatalog::open(&cfg.storage.catalog_db)
            .await
            .map_err(anyhow::Error::msg)?,
    );
    catalog.migrate().await.map_err(anyhow::Error::msg)?;
    match catalog.seed_crawl_targets_from_registry(false).await {
        Ok(0) => {}
        Ok(inserted) => info!(inserted, "seeded crawl targets from the game registry"),
        Err(error) => tracing::warn!(%error, "seed crawl targets from registry failed"),
    }
    let runtime = Arc::new(
        glass_core::db_sea::SeaRuntime::open(&cfg.storage.runtime_db)
            .await
            .map_err(anyhow::Error::msg)?,
    );
    runtime.migrate().await.map_err(anyhow::Error::msg)?;
    let state = Arc::new(
        MasterState::new(cfg.clone(), catalog, runtime)
            .await
            .with_dev_mode(args.dev),
    );

    let perf_state = Arc::clone(&state);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(glass_master::perf::MEMORY_SAMPLE_INTERVAL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            perf_state.perf.sample_memory();
        }
    });

    let warm_state = Arc::clone(&state);
    tokio::spawn(async move {
        let window_days = warm_state
            .query_window_days
            .load(std::sync::atomic::Ordering::Relaxed);
        let _ = warm_state.catalog_stats_cached(window_days).await;
    });

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let sched_handle = spawn_scheduler(Arc::clone(&state), shutdown_rx.clone());
    let flush_handle = spawn_telemetry_flusher(Arc::clone(&state), shutdown_rx.clone());
    let backup_handle = spawn_backup_timer(Arc::clone(&state), shutdown_rx.clone());
    let _retention_handle = spawn_retention_timer(shutdown_rx.clone());
    let release_repo = state.config.update.github_repo.clone();
    let release_token = if state.config.update.github_token.trim().is_empty() {
        std::env::var("GITHUB_TOKEN").unwrap_or_default()
    } else {
        state.config.update.github_token.clone()
    };
    let release_interval = state.config.update.check_interval_secs;
    let _release_handle = tokio::spawn(release_watch::run(
        Arc::clone(&state),
        release_repo,
        release_token,
        release_interval,
        shutdown_rx.clone(),
    ));

    let human_app = build_router(Arc::clone(&state));
    let machine_app = build_machine_router(Arc::clone(&state));

    let mut human_binds = vec![cfg.master.bind_addr.clone()];
    human_binds.extend(cfg.master.extra_human_binds.iter().cloned());
    let mut machine_binds = vec![cfg.master.machine_bind_addr.clone()];
    machine_binds.extend(cfg.master.extra_machine_binds.iter().cloned());

    let mut server_handles = Vec::new();
    for addr in human_binds {
        let listener = TcpListener::bind(&addr)
            .await
            .with_context(|| format!("bind human listener {addr}"))?;
        info!(addr = %addr, plane = "human", "glass-master listening");
        server_handles.push(tokio::spawn(serve_listener(
            listener,
            human_app.clone(),
            shutdown_rx.clone(),
        )));
    }
    for addr in machine_binds {
        let listener = TcpListener::bind(&addr)
            .await
            .with_context(|| format!("bind machine listener {addr}"))?;
        info!(addr = %addr, plane = "machine", "glass-master listening");
        server_handles.push(tokio::spawn(serve_listener(
            listener,
            machine_app.clone(),
            shutdown_rx.clone(),
        )));
    }
    let tls_bind = cfg.master.tls_machine_bind_addr.trim().to_owned();
    if !tls_bind.is_empty() {
        let cert_path = cfg.master.tls_cert_path.trim();
        let key_path = cfg.master.tls_key_path.trim();
        if cert_path.is_empty() || key_path.is_empty() {
            bail!(
                "master.tls_machine_bind_addr requires master.tls_cert_path and master.tls_key_path"
            );
        }
        let server_config = glass_master::tls::load_server_config(cert_path, key_path)?;
        let listener = TcpListener::bind(&tls_bind)
            .await
            .with_context(|| format!("bind TLS machine listener {tls_bind}"))?;
        info!(addr = %tls_bind, plane = "machine-tls", "glass-master listening");
        let tls_app = machine_app.clone();
        server_handles.push(tokio::spawn(async move {
            if let Err(err) = glass_master::tls::serve_listener(
                listener,
                tls_app,
                server_config,
                shutdown_rx.clone(),
            )
            .await
            {
                tracing::error!(error = %format!("{err:#}"), "TLS machine listener stopped");
            }
        }));
    }

    shutdown_signal().await;
    let _ = shutdown_tx.send(true);
    for handle in server_handles {
        let _ = handle.await;
    }

    let _ = sched_handle.await;
    let _ = flush_handle.await;
    let _ = backup_handle.await;
    Ok(())
}

/// Serves one listener until the shared shutdown watch flips to `true`.
async fn serve_listener(
    listener: TcpListener,
    app: axum::Router,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let serve = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        loop {
            if *shutdown_rx.borrow_and_update() {
                break;
            }
            if shutdown_rx.changed().await.is_err() {
                break;
            }
        }
    });
    if let Err(err) = serve.await {
        tracing::error!(error = %err, "glass-master listener stopped with error");
    }
}

/// Resolves on the first of `SIGINT` (Ctrl-C), `SIGTERM` (`systemctl stop`), or `SIGQUIT`.
///
/// `systemctl stop` sends `SIGTERM`; listening only for Ctrl-C would leave every stop
/// waiting out `TimeoutStopSec` before the process is killed.
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal as unix_signal};
        let mut term = match unix_signal(SignalKind::terminate()) {
            Ok(sig) => sig,
            Err(err) => {
                tracing::warn!(error = %err, "failed to install SIGTERM handler; Ctrl-C only");
                let _ = tokio::signal::ctrl_c().await;
                return;
            }
        };
        let mut quit = unix_signal(SignalKind::quit()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => tracing::info!("received SIGINT; shutting down"),
            _ = term.recv() => tracing::info!("received SIGTERM; shutting down"),
            _ = async {
                match quit.as_mut() {
                    Some(sig) => sig.recv().await,
                    None => std::future::pending().await,
                }
            } => tracing::info!("received SIGQUIT; shutting down"),
        }
    }
    #[cfg(not(unix))]
    {
        // WinSW and `services.msc` stop a console app with CTRL_BREAK / CTRL_CLOSE,
        // not CTRL_C; listening for only one of them makes Windows stops non-graceful.
        use tokio::signal::windows;
        let mut brk = windows::ctrl_break().ok();
        let mut close = windows::ctrl_close().ok();
        let mut shutdown = windows::ctrl_shutdown().ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => tracing::info!("received Ctrl-C; shutting down"),
            _ = async {
                match brk.as_mut() {
                    Some(sig) => sig.recv().await,
                    None => std::future::pending().await,
                }
            } => tracing::info!("received CTRL_BREAK; shutting down"),
            _ = async {
                match close.as_mut() {
                    Some(sig) => sig.recv().await,
                    None => std::future::pending().await,
                }
            } => tracing::info!("received CTRL_CLOSE; shutting down"),
            _ = async {
                match shutdown.as_mut() {
                    Some(sig) => sig.recv().await,
                    None => std::future::pending().await,
                }
            } => tracing::info!("received CTRL_SHUTDOWN; shutting down"),
        }
    }
}
