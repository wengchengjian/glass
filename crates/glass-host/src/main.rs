//! Execution host daemon binary (`glass-host`).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use clap::{Args, Parser, Subcommand};
use tokio::sync::watch;

use glass_core::config::GlassConfig;
use glass_host::crawler::LiveCrawlExecutor;
use glass_host::daemon::{DaemonExit, HostDaemon, HostDaemonOptions};
use glass_host::proxy::ProxyManager;
use glass_host::telemetry::{host_platform, machine_id};
use glass_host::updater::{SelfUpdater, ws_url_to_http_base};

#[derive(Debug, Parser)]
#[command(name = "glass-host", version, about = "Glass Rust execution host")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run the multiplexed execution host daemon connected to `glass-master`.
    Run(RunArgs),
    /// Print host platform and machine fingerprint diagnostics.
    SelfCheck,
}

#[derive(Debug, Args)]
struct RunArgs {
    /// Path to YAML configuration file (`config.yaml`).
    #[arg(long, default_value = "config.yaml")]
    config: PathBuf,
    /// Override `host.master_url` from configuration.
    #[arg(long)]
    master_url: Option<String>,
    /// Override `host.host_id` from configuration.
    #[arg(long)]
    host_id: Option<String>,
    /// Override `host.cluster_token` from configuration.
    #[arg(long)]
    token: Option<String>,
    /// Override logical worker count (`host.min_workers`).
    #[arg(long)]
    workers: Option<u32>,
    /// Fixed concurrency slots per logical worker (`0`/omitted = `host.capacity*`).
    #[arg(long)]
    capacity: Option<u32>,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    match cli.command {
        Command::Run(args) => run_daemon(args).await,
        Command::SelfCheck => run_self_check(),
    }
}

async fn run_daemon(args: RunArgs) -> Result<()> {
    let mut cfg = if args.config.exists() {
        GlassConfig::load_file(&args.config)?
    } else {
        GlassConfig::default()
    };
    if let Some(url) = args.master_url {
        cfg.host.master_url = url;
    }
    if let Some(hid) = args.host_id {
        cfg.host.host_id = hid;
    }
    if let Some(tok) = args.token {
        cfg.host.cluster_token = tok;
    }
    if let Some(workers) = args.workers {
        cfg.host.min_workers = workers.max(1);
        cfg.host.max_workers = cfg.host.max_workers.max(cfg.host.min_workers);
    }

    let mut proxy_manager = ProxyManager::new(cfg.proxy.clone());
    if let Some(master_url) = cfg
        .host
        .master_url
        .split(',')
        .map(str::trim)
        .find(|url| !url.is_empty())
    {
        proxy_manager = proxy_manager.with_broker(
            ws_url_to_http_base(master_url),
            cfg.host.cluster_token.clone(),
            cfg.host.host_id.clone(),
            (!cfg.host.master_ca_pem_path.trim().is_empty())
                .then(|| Path::new(cfg.host.master_ca_pem_path.trim())),
        );
    }
    let proxy_manager = Arc::new(proxy_manager);
    let executor = Arc::new(LiveCrawlExecutor::new(proxy_manager));

    let current_exe = std::env::current_exe()?;
    let running_version =
        SelfUpdater::effective_version_for_exe(&current_exe, env!("CARGO_PKG_VERSION"));
    let updater = if !cfg.update.public_key_hex.trim().is_empty() {
        Some(
            SelfUpdater::for_current_exe(
                cfg.update.public_key_hex.clone(),
                running_version.clone(),
            )?
            .with_ml_dsa_public_key(cfg.update.ml_dsa_public_key_hex.clone())
            .with_master_auth(&cfg.host.master_url, cfg.host.cluster_token.clone())
            .with_master_ca(cfg.host.master_ca_pem_path.clone()),
        )
    } else {
        None
    };

    let mut options = HostDaemonOptions::from_config(cfg);
    options.host_version = running_version;
    if let Some(capacity) = args.capacity {
        options.worker_capacity = capacity;
    }
    let daemon = HostDaemon::new(options, executor, updater);

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    tokio::spawn(async move {
        shutdown_signal().await;
        let _ = shutdown_tx.send(true);
        shutdown_signal().await;
        tracing::warn!("second shutdown signal; forcing immediate exit");
        std::process::exit(1);
    });

    match daemon.run(shutdown_rx).await? {
        DaemonExit::Shutdown => Ok(()),
        DaemonExit::RestartForUpdate(path) => {
            tracing::info!(path = %path.display(), "update installed; exiting with code 42 for supervisor restart");
            std::process::exit(42);
        }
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

fn run_self_check() -> Result<()> {
    println!("platform={}", host_platform());
    println!("machine_id={}", machine_id());
    Ok(())
}
