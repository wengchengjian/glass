//! Command-line interface (`clap`) for `glass-master`: ops subcommands plus the
//! server entry point. Handlers live here; `serve` stays in `main.rs`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};
use rand::RngCore;

use glass_core::config::GlassConfig;
use glass_core::crypto::{hash_password, hash_session_token};
use glass_core::db_sea::{
    SeaCatalog as CatalogDb, SeaCrawlTargetRow as CrawlTargetRow, SeaRuntime as RuntimeDb,
};
use glass_proto::Source;
use serde_json::json;

#[derive(Debug, Parser)]
#[command(name = "glass-master", version, about = "Glass Rust control plane")]
pub(crate) struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Start the `glass-master` HTTP, SSE, and WebSocket server.
    Serve(ServeArgs),
    /// Create or reset an active administrator account in `catalog.db`.
    InitAdmin(InitAdminArgs),
    /// Disable TOTP for an account (operator lockout recovery).
    ResetTotp(ResetTotpArgs),
    /// Issue, list, or revoke per-host machine tokens.
    HostToken(HostTokenArgs),
    /// Inspect, add, or toggle crawl targets in `catalog.db`.
    Targets(TargetsArgs),
    /// Print current backfill job state from `catalog.db`.
    BackfillStatus(ConfigArgs),
    /// Print catalog summary counts from `catalog.db`.
    Stats(StatsArgs),
    /// Print crawl/proxy diagnostics (budget, queues, attribution, flags).
    Diag(DiagArgs),
    /// Apply pending catalog migrations and print summary counts.
    Migrate(ConfigArgs),
    /// Prune old deploy snapshots and binary backups next to this executable.
    Prune,
}
impl Cli {
    /// Parses the subcommand and runs it. `serve` and `init_tracing` stay in the
    /// binary root because they bootstrap the whole process, not just the CLI.
    pub(crate) async fn run(self) -> Result<()> {
        match self.command {
            Some(Command::Serve(args)) => {
                crate::init_tracing();
                crate::serve(args).await
            }
            None => {
                crate::init_tracing();
                crate::serve(ServeArgs::default()).await
            }
            Some(Command::InitAdmin(args)) => run_init_admin(args).await,
            Some(Command::ResetTotp(args)) => run_reset_totp(args).await,
            Some(Command::HostToken(args)) => run_host_token(args).await,
            Some(Command::Targets(args)) => run_targets(args).await,
            Some(Command::BackfillStatus(args)) => run_backfill_status(args).await,
            Some(Command::Stats(args)) => run_stats(args).await,
            Some(Command::Diag(args)) => run_diag(args).await,
            Some(Command::Migrate(args)) => run_migrate(args).await,
            Some(Command::Prune) => run_prune(),
        }
    }
}

#[derive(Debug, Args, Default)]
pub(crate) struct ServeArgs {
    /// Path to YAML configuration file (`config.yaml`).
    #[arg(long, default_value = "config.yaml")]
    pub(crate) config: PathBuf,
    /// Optional bind address overriding `master.bind_addr`.
    #[arg(long)]
    pub(crate) bind: Option<String>,
    /// Explicitly run in local development mode (relaxes cluster_token/credential_key/CORS guards).
    #[arg(long, default_value_t = false)]
    pub(crate) dev: bool,
}

#[derive(Debug, Args)]
struct ConfigArgs {
    /// Path to YAML configuration file (`config.yaml`).
    #[arg(long, default_value = "config.yaml")]
    config: PathBuf,
}

#[derive(Debug, Args)]
struct DiagArgs {
    /// Path to YAML configuration file (`config.yaml`).
    #[arg(long, default_value = "config.yaml")]
    config: PathBuf,
    /// Window: `1h`, `6h`, `24h`, or a minute count.
    #[arg(long, default_value = "1h")]
    window: String,
    /// Print the full JSON payload instead of the human summary.
    #[arg(long, default_value_t = false)]
    json: bool,
}

#[derive(Debug, Args)]
struct InitAdminArgs {
    /// Path to YAML configuration file (`config.yaml`).
    #[arg(long, default_value = "config.yaml")]
    config: PathBuf,
    /// Admin username to create or reset.
    #[arg(long)]
    username: String,
    /// Plaintext password (hashed with scrypt before saving).
    #[arg(long)]
    password: String,
    /// Optional display name.
    #[arg(long, default_value = "Administrator")]
    display_name: String,
}

#[derive(Debug, Args)]
struct ResetTotpArgs {
    /// Path to YAML configuration file (`config.yaml`).
    #[arg(long, default_value = "config.yaml")]
    config: PathBuf,
    /// Account username to unlock.
    #[arg(long)]
    username: String,
}

#[derive(Debug, Args)]
struct HostTokenArgs {
    #[command(subcommand)]
    action: HostTokenAction,
}

#[derive(Debug, Subcommand)]
enum HostTokenAction {
    /// Issue a token for one host (the raw value is printed once).
    Issue {
        /// Path to YAML configuration file (`config.yaml`).
        #[arg(long, default_value = "config.yaml")]
        config: PathBuf,
        /// Host id as stored in `catalog.db` (`hosts.host_id`).
        #[arg(long)]
        host_id: String,
        /// Comma-separated scopes: `host:self`, `hosts:read`, `release:push`, `metrics:read`.
        #[arg(long, default_value = "host:self")]
        scopes: String,
    },
    /// Revoke a machine token by id.
    Revoke {
        /// Path to YAML configuration file (`config.yaml`).
        #[arg(long, default_value = "config.yaml")]
        config: PathBuf,
        /// Token id from `list`.
        #[arg(long)]
        token_id: i64,
    },
    /// List machine tokens (hashes are never printed).
    List {
        /// Path to YAML configuration file (`config.yaml`).
        #[arg(long, default_value = "config.yaml")]
        config: PathBuf,
        /// Optional host id filter.
        #[arg(long)]
        host_id: Option<String>,
    },
}

#[derive(Debug, Args)]
struct TargetsArgs {
    /// Path to YAML configuration file (`config.yaml`).
    #[arg(long, default_value = "config.yaml")]
    config: PathBuf,
    /// Optional marketplace source filter (`demo-market`, `demo-exchange`, `demo-market`, `demo-exchange`).
    #[arg(long)]
    source: Option<String>,
    /// Optional canonical game slug filter (`demo`, `demo`, ...).
    #[arg(long)]
    game: Option<String>,
    /// Enable matching targets.
    #[arg(long, conflicts_with = "disable")]
    enable: bool,
    /// Disable matching targets.
    #[arg(long, conflicts_with = "enable")]
    disable: bool,
    /// Add (or refresh) the crawl target for this platform game id.
    #[arg(long, value_name = "GAME_ID", conflicts_with_all = ["game", "enable", "disable"])]
    add: Option<String>,
    /// Platform qualifier for `--add` (defaults to the source's configured platform).
    #[arg(long, requires = "add")]
    platform: Option<String>,
    /// Re-scan GAMES and insert every missing built-in target (may re-add deleted games).
    #[arg(long, conflicts_with_all = ["game", "enable", "disable", "add", "platform"])]
    sync: bool,
}

#[derive(Debug, Args)]
struct StatsArgs {
    /// Path to YAML configuration file (`config.yaml`).
    #[arg(long, default_value = "config.yaml")]
    config: PathBuf,
    /// Query window in days.
    #[arg(long, default_value_t = 30)]
    days: u32,
}

pub(crate) fn load_config(path: &Path) -> Result<GlassConfig> {
    if path.exists() {
        Ok(GlassConfig::load_file(path)?)
    } else {
        Ok(GlassConfig::default())
    }
}

async fn run_init_admin(args: InitAdminArgs) -> Result<()> {
    let cfg = load_config(&args.config)?;
    let catalog = CatalogDb::open(&cfg.storage.catalog_db).await?;
    let pw_hash = hash_password(&args.password).map_err(|e| anyhow::anyhow!("{e}"))?;
    let action = if let Some(existing) = catalog.get_user_by_username(&args.username).await? {
        catalog.update_password_hash(existing.id, &pw_hash).await?;
        catalog.set_user_role(existing.id, "admin").await?;
        catalog.set_user_active(existing.id, true).await?;
        "updated"
    } else {
        let _id = catalog
            .create_user(&args.username, &args.display_name, &pw_hash, "admin")
            .await?;
        "created"
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "ok": true,
            "action": action,
            "username": args.username,
            "role": "admin",
        }))?
    );
    Ok(())
}

async fn run_reset_totp(args: ResetTotpArgs) -> Result<()> {
    let cfg = load_config(&args.config)?;
    let catalog = CatalogDb::open(&cfg.storage.catalog_db).await?;
    let Some(user) = catalog.get_user_by_username(&args.username).await? else {
        bail!("user {} not found", args.username);
    };
    catalog.disable_user_totp(user.id).await?;
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "ok": true,
            "username": args.username,
            "totp_enabled": false,
        }))?
    );
    Ok(())
}

async fn run_host_token(args: HostTokenArgs) -> Result<()> {
    const ALLOWED_SCOPES: [&str; 4] = ["host:self", "hosts:read", "release:push", "metrics:read"];
    match args.action {
        HostTokenAction::Issue {
            config,
            host_id,
            scopes,
        } => {
            let cfg = load_config(&config)?;
            let catalog = CatalogDb::open(&cfg.storage.catalog_db).await?;
            let mut scope_list: Vec<String> = scopes
                .split(',')
                .map(str::trim)
                .filter(|scope| !scope.is_empty())
                .map(str::to_owned)
                .collect();
            scope_list.sort();
            scope_list.dedup();
            if scope_list.is_empty() {
                bail!("at least one scope is required");
            }
            if let Some(unknown) = scope_list
                .iter()
                .find(|scope| !ALLOWED_SCOPES.contains(&scope.as_str()))
            {
                bail!("unknown machine scope: {unknown}");
            }
            let mut bytes = [0u8; 32];
            rand::rngs::OsRng.fill_bytes(&mut bytes);
            let raw_token = hex::encode(bytes);
            let token_id = catalog
                .create_host_token(
                    &host_id,
                    &hash_session_token(&raw_token),
                    &scope_list.join(","),
                )
                .await?;
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "id": token_id,
                    "host_id": host_id,
                    "scopes": scope_list,
                    "token": raw_token,
                }))?
            );
        }
        HostTokenAction::Revoke { config, token_id } => {
            let cfg = load_config(&config)?;
            let catalog = CatalogDb::open(&cfg.storage.catalog_db).await?;
            let revoked = catalog.revoke_host_token(token_id).await?;
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "token_id": token_id,
                    "revoked": revoked,
                }))?
            );
        }
        HostTokenAction::List { config, host_id } => {
            let cfg = load_config(&config)?;
            let catalog = CatalogDb::open(&cfg.storage.catalog_db).await?;
            let rows = catalog.list_host_tokens(host_id.as_deref()).await?;
            println!("{}", serde_json::to_string_pretty(&rows)?);
        }
    }
    Ok(())
}

async fn run_targets(args: TargetsArgs) -> Result<()> {
    let cfg = load_config(&args.config)?;
    let catalog = CatalogDb::open(&cfg.storage.catalog_db).await?;
    if args.sync {
        let inserted = catalog.seed_crawl_targets_from_registry(true).await?;
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": true,
                "inserted": inserted,
            }))?
        );
        return Ok(());
    }
    if let Some(game_id) = args.add.clone() {
        return add_target(&catalog, &args, &game_id).await;
    }
    let mut targets = catalog.list_crawl_targets().await?;
    if let Some(ref src) = args.source {
        targets.retain(|t| t.source == *src);
    }
    if let Some(ref game) = args.game {
        targets.retain(|t| t.game_id == *game);
    }
    if args.enable || args.disable {
        let new_enabled = args.enable;
        for target in &mut targets {
            target.enabled = new_enabled;
            catalog.upsert_crawl_target(target).await?;
        }
    }
    let out: Vec<_> = targets
        .into_iter()
        .map(|t| {
            json!({
                "source": t.source,
                "game_id": t.game_id,
                "platform": t.platform,
                "enabled": t.enabled,
                "mode": t.mode,
                "backfill_generation": t.backfill_generation,
            })
        })
        .collect();
    println!("{}", serde_json::to_string_pretty(&out)?);
    Ok(())
}

/// Adds or refreshes one crawl target, preserving the state of an existing row.
async fn add_target(catalog: &CatalogDb, args: &TargetsArgs, game_id: &str) -> Result<()> {
    let game_id = game_id.trim();
    if game_id.is_empty() {
        bail!("--add requires a non-empty game id");
    }
    let Some(raw_source) = args.source.as_deref() else {
        bail!("--add requires --source <demo-market|demo-exchange|demo-market|demo-exchange>");
    };
    let source =
        Source::parse_str(raw_source).with_context(|| format!("unknown source {raw_source:?}"))?;
    let platform = match args.platform.as_deref() {
        Some(platform) => platform.trim().to_owned(),
        None => catalog
            .list_crawl_sources()
            .await?
            .into_iter()
            .find(|row| row.source == source.as_str())
            .map_or_else(String::new, |row| row.platform),
    };
    let existing = catalog
        .get_crawl_target(source.as_str(), game_id, &platform)
        .await?;
    let target = CrawlTargetRow {
        source: source.as_str().to_owned(),
        game_id: game_id.to_owned(),
        platform: platform.clone(),
        enabled: existing.as_ref().is_none_or(|row| row.enabled),
        mode: existing
            .as_ref()
            .map_or_else(|| "forward".to_owned(), |row| row.mode.clone()),
        backfill_generation: existing.as_ref().map_or(0, |row| row.backfill_generation),
    };
    catalog.upsert_crawl_target(&target).await?;
    let game = glass_core::games::GAMES.iter().find(|game| {
        game.ids
            .iter()
            .any(|(known, id)| *known == source && *id == game_id)
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "ok": true,
            "created": existing.is_none(),
            "source": target.source,
            "game_id": target.game_id,
            "game": game.map(|game| game.name),
            "registered": game.is_some(),
            "platform": target.platform,
            "enabled": target.enabled,
            "mode": target.mode,
        }))?
    );
    Ok(())
}

async fn run_backfill_status(args: ConfigArgs) -> Result<()> {
    let cfg = load_config(&args.config)?;
    let catalog = CatalogDb::open(&cfg.storage.catalog_db).await?;
    let jobs: Vec<_> = catalog
        .list_backfill_jobs()
        .await?
        .into_iter()
        .map(|j| {
            json!({
                "source": j.source,
                "game_id": j.game_id,
                "platform": j.platform,
                "status": j.status,
                "phase": j.phase,
                "page": j.page,
                "pages_done": j.pages_done,
                "new_accounts": j.new_accounts,
                "skipped": j.skipped,
                "generation": j.generation,
                "updated_at": j.updated_at,
            })
        })
        .collect();
    println!("{}", serde_json::to_string_pretty(&jobs)?);
    Ok(())
}

fn run_prune() -> Result<()> {
    let report = glass_master::retention::run();
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

async fn run_stats(args: StatsArgs) -> Result<()> {
    let cfg = load_config(&args.config)?;
    let catalog = CatalogDb::open(&cfg.storage.catalog_db).await?;
    let stats = catalog.catalog_stats(args.days.clamp(1, 365)).await?;
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "days": args.days.clamp(1, 365),
            "total": stats.total,
            "active": stats.active,
            "sold": stats.sold,
            "by_source": stats.by_source,
            "by_game": stats.by_game,
        }))?
    );
    Ok(())
}

async fn run_diag(args: DiagArgs) -> Result<()> {
    let cfg = load_config(&args.config)?;
    let catalog = CatalogDb::open(&cfg.storage.catalog_db).await?;
    let runtime = RuntimeDb::open(&cfg.storage.runtime_db).await?;
    catalog.set_sqlite_busy_timeout(60_000).await?;
    runtime.set_sqlite_busy_timeout(60_000).await?;
    let limit = catalog
        .get_setting("daily_proxy_budget")
        .await?
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .unwrap_or(2000);
    let now = chrono::Utc::now();
    let day_start = glass_master::budget::shanghai_day_start(now)
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let used = runtime.proxy_extractions_since(&day_start).await?;
    let budget = glass_master::budget::DailyBudget::new(limit, used, now).status(now);
    let diag = glass_master::diagnostics::build(
        &catalog,
        &runtime,
        glass_master::diagnostics::parse_window(Some(&args.window)),
        budget,
        now,
    )
    .await?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&diag)?);
        return Ok(());
    }
    println!(
        "budget  {}/{} used, {} left, refill {}/h, paced_out={}, exhausted={}, resets {}",
        diag.budget.used,
        diag.budget.limit,
        diag.budget.remaining_today,
        diag.budget.refill_per_hour,
        diag.budget.paced_out,
        diag.budget.exhausted,
        diag.budget.resets_at
    );
    if let Some(at) = &diag.budget.projected_exhaustion_at {
        println!("projected exhaustion at {at}");
    }
    println!(
        "queue   pending {}, leased {}, deferred {}",
        diag.queues.pending_total, diag.queues.leased_total, diag.queues.deferred_pending
    );
    println!(
        "usage({}) extract {}, reuse {}, fail {}",
        diag.window, diag.usage.extractions, diag.usage.reuses, diag.usage.failures
    );
    for bucket in &diag.usage.by_source {
        println!(
            "  source {:<12} extract {:>6} reuse {:>6} fail {:>4}",
            bucket.key, bucket.extractions, bucket.reuses, bucket.failures
        );
    }
    for source in &diag.adaptive {
        let ceiling = source
            .ceiling_interval_ms
            .map_or_else(|| "-".to_owned(), |ms| ms.to_string());
        let arms = source
            .arms
            .iter()
            .map(|arm| {
                format!(
                    "{} {:.2} p/lease {:.0} IP/1k ({} attempts)",
                    arm.arm, arm.pages_per_lease, arm.cost_per_1k_valid_pages, arm.attempts
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        println!(
            "adaptive {:<12} mode {:<7} target {:>4.1}% ceiling {:>5}ms block {:.2}% pages/lease {:.2} business {} [{}]",
            source.source,
            source.mode,
            source.target_block_rate * 100.0,
            ceiling,
            source.block_rate * 100.0,
            source.pages_per_lease,
            source.valid_details,
            arms
        );
    }
    for flag in &diag.flags {
        println!("[{}] {}: {}", flag.severity, flag.code, flag.message);
    }
    if diag.flags.is_empty() {
        println!("flags   none");
    }
    Ok(())
}

async fn run_migrate(args: ConfigArgs) -> Result<()> {
    let cfg = load_config(&args.config)?;
    let catalog = CatalogDb::open(&cfg.storage.catalog_db).await?;
    catalog.set_sqlite_busy_timeout(60_000).await?;
    catalog.migrate().await?;
    let stats = catalog.catalog_stats(30).await?;
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "migrated": true,
            "catalog_db": cfg.storage.catalog_db,
            "total": stats.total,
            "active": stats.active,
            "sold": stats.sold,
            "by_source": stats.by_source,
            "by_game": stats.by_game,
        }))?
    );
    Ok(())
}
