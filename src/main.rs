mod cache;
mod clients;
mod commands;
mod config;
mod matching;
mod output;
mod secrets;

use cache::{CacheDb, CachedEntry};
use clap::{Parser, Subcommand, ValueEnum};
use clients::{
    build_http_client, fetch_llm_stats_account, fetch_llm_stats_data, fetch_model_indexes,
    fetch_provider_models, ApiError, ProviderModel, QuotaInfo, StatsModel,
};
use config::{load_config, AppPaths};
use matching::{apply_category_ranks, match_and_rank, sort_ranked};
use output::{print_results, OutputFormat, ATTRIBUTION};
use secrets::{
    delete_secret, harden_file, mask_secret, redact_text, resolve_secrets_with_cache, set_secret,
    SecretCache, SecretProvider,
};
use std::process::ExitCode;

fn read_cache<T: serde::de::DeserializeOwned>(db: &CacheDb, key: &str) -> Option<CachedEntry<T>> {
    match db.get::<T>(key) {
        Ok(entry) => entry,
        Err(e) => {
            eprintln!("warning: cache entry '{key}' is unreadable ({e}); refetching");
            None
        }
    }
}

#[derive(Parser)]
#[command(
    name = "free-llm-rating",
    version,
    about = "Rank free LLM models using LLM Stats"
)]
struct Cli {
    #[arg(long, global = true)]
    kilo_key: Option<String>,
    #[arg(long, global = true)]
    openrouter_key: Option<String>,
    #[arg(long, global = true)]
    stats_key: Option<String>,
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum ProviderFilter {
    Kilo,
    Openrouter,
    All,
}

#[derive(Subcommand)]
enum Commands {
    List {
        #[arg(long, value_enum, default_value_t = ProviderFilter::All)]
        provider: ProviderFilter,
        #[arg(long)]
        category: Option<String>,
        #[arg(long, value_enum, default_value_t = OutputFormat::Table)]
        format: OutputFormat,
        #[arg(long)]
        refresh: bool,
        #[arg(long)]
        strict_zero_price: bool,
        #[arg(long)]
        matched_only: bool,
    },
    Top {
        #[arg(short = 'n', long, default_value_t = 10)]
        limit: usize,
        #[arg(long)]
        category: Option<String>,
        #[arg(long, value_enum, default_value_t = OutputFormat::Table)]
        format: OutputFormat,
        #[arg(long)]
        refresh: bool,
    },
    Auth {
        #[command(subcommand)]
        action: AuthAction,
    },
    Quota,
    Refresh,
    Daemon {
        #[command(subcommand)]
        action: commands::DaemonAction,
    },
}

#[derive(Subcommand)]
enum AuthAction {
    Set { provider: SecretProvider },
    Delete { provider: SecretProvider },
    Status,
}

fn command_touches_secrets(command: &Commands) -> bool {
    match command {
        Commands::Auth { .. }
        | Commands::Quota
        | Commands::Refresh
        | Commands::List { .. }
        | Commands::Top { .. } => true,
        Commands::Daemon { action } => matches!(action, commands::DaemonAction::Run),
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let paths = AppPaths::resolve();
    let secrets_path = paths.secrets_file();
    if command_touches_secrets(&cli.command) {
        if let Err(e) = harden_file(&secrets_path) {
            eprintln!(
                "warning: could not restrict ACL on {}: {e}",
                secrets_path.display()
            );
        }
    }
    let cfg = match load_config(&paths) {
        Ok(cfg) => cfg,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };

    let mut secret_cache = resolve_secrets_with_cache(&paths.secrets_file());
    let kilo_sec = secret_cache.resolve(SecretProvider::Kilo, cli.kilo_key.as_deref());
    let or_sec = secret_cache.resolve(SecretProvider::Openrouter, cli.openrouter_key.as_deref());
    let stats_sec = secret_cache.resolve(SecretProvider::LlmStats, cli.stats_key.as_deref());

    let secret_vals: Vec<&str> = [kilo_sec.as_ref(), or_sec.as_ref(), stats_sec.as_ref()]
        .into_iter()
        .flatten()
        .map(|s| s.value.as_str())
        .collect();

    let code = match cli.command {
        Commands::Auth { action } => handle_auth(action, &paths, &mut secret_cache),
        Commands::Quota => {
            match handle_quota(&paths, &cfg, stats_sec.as_ref().map(|s| s.value.as_str())).await {
                Ok(()) => 0,
                Err((c, msg)) => {
                    eprintln!("error: {}", redact_text(&msg, &secret_vals));
                    c
                }
            }
        }
        Commands::Refresh => {
            match handle_refresh(&paths, &cfg, stats_sec.as_ref().map(|s| s.value.as_str())).await {
                Ok(code) => code,
                Err((c, msg)) => {
                    eprintln!("error: {}", redact_text(&msg, &secret_vals));
                    c
                }
            }
        }
        Commands::List {
            provider,
            category,
            format,
            refresh,
            strict_zero_price,
            matched_only,
        } => {
            let cat = category.unwrap_or_else(|| cfg.default_category.clone());
            let options = ListOptions {
                provider,
                category: &cat,
                format,
                refresh,
                strict_zero_price,
                matched_only,
                limit: None,
                kilo_key: kilo_sec.as_ref().map(|s| s.value.as_str()),
                or_key: or_sec.as_ref().map(|s| s.value.as_str()),
                stats_key: stats_sec.as_ref().map(|s| s.value.as_str()),
            };
            match handle_list(&paths, &cfg, options).await {
                Ok(()) => 0,
                Err((c, msg)) => {
                    eprintln!("error: {}", redact_text(&msg, &secret_vals));
                    c
                }
            }
        }
        Commands::Top {
            limit,
            category,
            format,
            refresh,
        } => {
            let cat = category.unwrap_or_else(|| cfg.default_category.clone());
            let options = ListOptions {
                provider: ProviderFilter::All,
                category: &cat,
                format,
                refresh,
                strict_zero_price: false,
                matched_only: true,
                limit: Some(limit),
                kilo_key: kilo_sec.as_ref().map(|s| s.value.as_str()),
                or_key: or_sec.as_ref().map(|s| s.value.as_str()),
                stats_key: stats_sec.as_ref().map(|s| s.value.as_str()),
            };
            match handle_list(&paths, &cfg, options).await {
                Ok(()) => 0,
                Err((c, msg)) => {
                    eprintln!("error: {}", redact_text(&msg, &secret_vals));
                    c
                }
            }
        }
        Commands::Daemon { action } => {
            commands::handle_daemon(action, &paths, &cfg, &kilo_sec, &or_sec, &stats_sec).await
        }
    };

    ExitCode::from(code)
}

fn handle_auth(action: AuthAction, paths: &AppPaths, secret_cache: &mut SecretCache) -> u8 {
    match action {
        AuthAction::Set { provider } => {
            let prompt = format!("Enter API key for {}: ", provider.as_str());
            let val = match rpassword::prompt_password(prompt) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("error: failed to read secret: {e}");
                    return 3;
                }
            };
            match set_secret(provider, &val, &paths.secrets_file()) {
                Ok(src) => {
                    println!("Saved {} key in {}", provider.as_str(), src.as_str());
                    0
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    3
                }
            }
        }
        AuthAction::Delete { provider } => match delete_secret(provider, &paths.secrets_file()) {
            Ok(true) => {
                println!("Deleted {} key", provider.as_str());
                0
            }
            Ok(false) => {
                println!("No stored key found for {}", provider.as_str());
                0
            }
            Err(e) => {
                eprintln!("error: {e}");
                3
            }
        },
        AuthAction::Status => {
            for p in SecretProvider::all() {
                match secret_cache.resolve(p, None) {
                    Some(s) => println!(
                        "{}: set (source: {}, key: {})",
                        p.as_str(),
                        s.source.as_str(),
                        mask_secret(&s.value)
                    ),
                    None => println!("{}: not set", p.as_str()),
                }
            }
            0
        }
    }
}

async fn handle_quota(
    paths: &AppPaths,
    cfg: &config::Config,
    stats_key: Option<&str>,
) -> Result<(), (u8, String)> {
    let key = stats_key.ok_or_else(|| {
        (
            2,
            "missing LLM Stats API key (set via `free-llm-rating auth set llm-stats` or FREE_LLM_RATING_STATS_KEY)"
                .to_string(),
        )
    })?;
    let db = CacheDb::open(&paths.db_file()).map_err(|e| (3, e))?;
    let client = build_http_client().map_err(|e| (3, e.to_string()))?;

    match fetch_llm_stats_account(&client, &cfg.llm_stats_base_url, key).await {
        Ok(q) => {
            if let Err(e) = db.set("quota", &q) {
                return Err((3, e));
            }
            println!("LLM Stats quota:");
            println!("  remaining: {:?}", q.remaining);
            println!("  reset_at: {:?}", q.reset_at);
            println!("  rate_limit_remaining: {:?}", q.rate_limit_remaining);
            if let Some(acc) = q.account_json {
                println!(
                    "  account: {}",
                    serde_json::to_string_pretty(&acc).unwrap_or_default()
                );
            }
            if cfg.include_attribution {
                println!("\n{ATTRIBUTION}");
            }
            Ok(())
        }
        Err(e) => Err(e.into_exit_error("quota exceeded: ")),
    }
}

const REFRESH_DELAY_MS: u64 = 100;

async fn handle_refresh(
    paths: &AppPaths,
    cfg: &config::Config,
    stats_key: Option<&str>,
) -> Result<u8, (u8, String)> {
    let Some(key) = stats_key else {
        return Err((
            2,
            "missing LLM Stats API key (set via `free-llm-rating auth set llm-stats` or FREE_LLM_RATING_STATS_KEY)"
                .to_string(),
        ));
    };
    let db = CacheDb::open(&paths.db_file()).map_err(|e| (3, e))?;
    let client = build_http_client().map_err(|e| (3, e.to_string()))?;

    let (models, quota) = match fetch_llm_stats_data(&client, &cfg.llm_stats_base_url, key).await {
        Ok(value) => value,
        Err(e) => return Err(e.into_exit_error("LLM Stats quota exceeded: ")),
    };
    if models.is_empty() {
        return Err((3, "LLM Stats returned an empty model catalog".to_string()));
    }

    db.set("stats:models", &models).map_err(|e| (3, e))?;
    db.set::<QuotaInfo>("quota", &quota).map_err(|e| (3, e))?;

    let valid_indexes: std::collections::HashSet<String> = models
        .iter()
        .map(|model| format!("index:{}", model.id))
        .collect();
    for stale in db.keys_with_prefix("index:").map_err(|e| (3, e))? {
        if !valid_indexes.contains(&stale) {
            if let Err(e) = db.delete_key(&stale) {
                eprintln!("warning: could not remove stale cache key {stale}: {e}");
            }
        }
    }

    let total = models.len();
    let mut ok = 0usize;
    let mut failed = 0usize;
    for (i, model) in models.iter().enumerate() {
        match fetch_model_indexes(&client, &cfg.llm_stats_base_url, &model.id).await {
            Ok(map) => {
                db.set(&format!("index:{}", model.id), &map)
                    .map_err(|e| (3, e))?;
                ok += 1;
            }
            Err(e) => {
                failed += 1;
                if failed <= 10 {
                    eprintln!("warning: index refresh failed for {}: {e}", model.id);
                }
            }
        }
        if i + 1 < total {
            tokio::time::sleep(tokio::time::Duration::from_millis(REFRESH_DELAY_MS)).await;
        }
        if (i + 1) % 25 == 0 || i + 1 == total {
            eprintln!(
                "refreshed indexes: {}/{} (ok {ok}, failed {failed})",
                i + 1,
                total
            );
        }
    }

    println!(
        "Refreshed LLM Stats catalog ({} models) and indexes ({} ok, {} failed).",
        total, ok, failed
    );
    Ok(if total > 0 && failed == total { 3 } else { 0 })
}

pub(crate) struct ListOptions<'a> {
    pub(crate) provider: ProviderFilter,
    pub(crate) category: &'a str,
    pub(crate) format: OutputFormat,
    pub(crate) refresh: bool,
    pub(crate) strict_zero_price: bool,
    pub(crate) matched_only: bool,
    pub(crate) limit: Option<usize>,
    pub(crate) kilo_key: Option<&'a str>,
    pub(crate) or_key: Option<&'a str>,
    pub(crate) stats_key: Option<&'a str>,
}

pub(crate) async fn handle_list<'a>(
    paths: &AppPaths,
    cfg: &config::Config,
    options: ListOptions<'a>,
) -> Result<(), (u8, String)> {
    let ListOptions {
        provider,
        category,
        format,
        refresh,
        strict_zero_price,
        matched_only,
        limit,
        kilo_key,
        or_key,
        stats_key,
    } = options;
    paths.ensure_dirs().map_err(|e| (3, e.to_string()))?;
    let db = CacheDb::open(&paths.db_file()).map_err(|e| (3, e))?;
    let client = build_http_client().map_err(|e| (3, e.to_string()))?;

    let mut all_models: Vec<ProviderModel> = Vec::new();
    let mut failures: Vec<String> = Vec::new();
    let mut quota_failure: Option<ApiError> = None;
    let targets: Vec<(&str, &str, Option<&str>)> = match provider {
        ProviderFilter::Kilo => vec![("kilo", &cfg.kilo_models_url, kilo_key)],
        ProviderFilter::Openrouter => vec![("openrouter", &cfg.openrouter_models_url, or_key)],
        ProviderFilter::All => vec![
            ("kilo", &cfg.kilo_models_url, kilo_key),
            ("openrouter", &cfg.openrouter_models_url, or_key),
        ],
    };

    for (name, url, key) in targets {
        let cache_key = format!("catalog:{name}");
        let cached = read_cache::<Vec<ProviderModel>>(&db, &cache_key);
        if !refresh {
            if let Some(entry) = &cached {
                if CacheDb::is_fresh(entry, cfg.catalog_ttl_hours) {
                    all_models.extend(entry.value.clone());
                    continue;
                }
            }
        }
        match fetch_provider_models(&client, name, url, key).await {
            Ok(models) => {
                if let Err(e) = db.set(&cache_key, &models) {
                    eprintln!("warning: failed to cache catalog {cache_key}: {e}");
                }
                all_models.extend(models);
            }
            Err(err) => {
                if let Some(entry) = &cached {
                    eprintln!("warning: using cached {name} catalog due to: {err}");
                    all_models.extend(entry.value.clone());
                } else {
                    failures.push(format!("{name}: {err}"));
                    if quota_failure.is_none() && matches!(err, ApiError::QuotaExceeded { .. }) {
                        quota_failure = Some(err);
                    }
                }
            }
        }
    }

    if all_models.is_empty() && !failures.is_empty() {
        return match quota_failure {
            Some(err) => Err(err.into_exit_error("quota exceeded: ")),
            None => Err((3, failures.join("; "))),
        };
    }
    if !failures.is_empty() {
        eprintln!(
            "warning: provider(s) unavailable: {}; continuing with {} model(s)",
            failures.join("; "),
            all_models.len()
        );
    }

    let stats_cache_key = "stats:models";
    let cached_stats = read_cache::<Vec<StatsModel>>(&db, stats_cache_key);
    let mut stats_models: Vec<StatsModel> = Vec::new();

    let need_stats_fetch = refresh
        || cached_stats
            .as_ref()
            .map(|e| !CacheDb::is_fresh(e, cfg.stats_ttl_hours))
            .unwrap_or(true);

    if need_stats_fetch {
        if let Some(key) = stats_key {
            match fetch_llm_stats_data(&client, &cfg.llm_stats_base_url, key).await {
                Ok((models, quota)) => {
                    if let Err(e) = db.set(stats_cache_key, &models) {
                        eprintln!("warning: failed to cache {stats_cache_key}: {e}");
                    }
                    if let Err(e) = db.set::<QuotaInfo>("quota", &quota) {
                        eprintln!("warning: failed to cache quota: {e}");
                    }
                    stats_models = models;
                }
                Err(err) => {
                    if let Some(entry) = cached_stats {
                        if let ApiError::QuotaExceeded {
                            message,
                            reset_at,
                            help_url,
                        } = &err
                        {
                            eprintln!(
                                "warning: LLM Stats quota exceeded ({message}), using cached rankings (reset_at: {reset_at:?}, help: {help_url:?})"
                            );
                            stats_models = entry.value;
                        } else {
                            eprintln!("warning: using cached LLM Stats rankings due to: {err}");
                            stats_models = entry.value;
                        }
                    } else if matches!(err, ApiError::QuotaExceeded { .. }) {
                        return Err(err.into_exit_error("LLM Stats quota exceeded: "));
                    } else {
                        return Err((3, format!("llm-stats: {err}")));
                    }
                }
            }
        } else if let Some(entry) = cached_stats {
            stats_models = entry.value;
        } else {
            eprintln!("warning: LLM Stats API key not set; models will be shown unranked");
        }
    } else if let Some(entry) = cached_stats {
        stats_models = entry.value;
    }

    let aliases = db.load_aliases().unwrap_or_default();
    let (mut ranked, unranked) = match_and_rank(
        &all_models,
        &stats_models,
        &aliases,
        category,
        strict_zero_price,
        matched_only,
    );

    let mut unique_ids: Vec<String> = ranked
        .iter()
        .filter_map(|m| m.matched_stats_id.clone())
        .collect();
    unique_ids.sort();
    unique_ids.dedup();

    let mut index_map: std::collections::HashMap<
        String,
        std::collections::HashMap<String, (u32, f64)>,
    > = std::collections::HashMap::new();
    for sid in unique_ids {
        let key = format!("index:{sid}");
        let cached = read_cache::<std::collections::HashMap<String, (u32, f64)>>(&db, &key);
        if !refresh {
            if let Some(entry) = &cached {
                if CacheDb::is_fresh(entry, cfg.index_ttl_hours) {
                    index_map.insert(sid, entry.value.clone());
                    continue;
                }
            }
        }
        match fetch_model_indexes(&client, &cfg.llm_stats_base_url, &sid).await {
            Ok(map) => {
                if let Err(e) = db.set(&key, &map) {
                    eprintln!("warning: failed to cache index {key}: {e}");
                }
                index_map.insert(sid, map);
            }
            Err(e) => {
                if let Some(entry) = &cached {
                    eprintln!("warning: using cached indexes for {sid} due to: {e}");
                    index_map.insert(sid, entry.value.clone());
                } else {
                    eprintln!("warning: no indexes for {sid}: {e}");
                }
            }
        }
    }

    apply_category_ranks(&mut ranked, &index_map, category);
    sort_ranked(&mut ranked);

    if let Some(n) = limit {
        ranked.truncate(n);
    }

    print_results(
        format,
        category,
        &ranked,
        &unranked,
        cfg.include_attribution,
    )
    .map_err(|e| (3, e))
}
