mod content;
mod extract;
mod models;
mod provider;
mod server;
mod ssrf;
mod store;
mod sync;

#[cfg(test)]
mod tests;

use crate::models::VERSION;
use crate::provider::{FixtureProvider, Provider, XApiProvider};
use crate::server::{AppState, build_router};
use crate::store::{Store, token_origin};
use crate::sync::Syncer;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::server::graceful::GracefulShutdown;
use hyper_util::service::TowerToHyperService;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;

/// Where POST /api/sync/seed stores the pushed seed: LIVE_SEED_PATH, else next to the DB (/data).
fn live_seed_path(db_path: &str) -> PathBuf {
    if let Ok(v) = std::env::var("LIVE_SEED_PATH") {
        if !v.trim().is_empty() {
            return PathBuf::from(v);
        }
    }
    let db = PathBuf::from(db_path);
    match db.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.join("to-read-live-seed.json"),
        _ => PathBuf::from("./to-read-live-seed.json"),
    }
}

fn env_flag(key: &str) -> bool {
    matches!(
        std::env::var(key).ok().as_deref().map(str::trim),
        Some("1" | "true" | "TRUE" | "yes" | "YES")
    )
}

fn bind_is_loopback(bind: &str) -> bool {
    matches!(bind, "127.0.0.1" | "::1" | "localhost")
}

fn require_safe_outbound_url(name: &str, raw: &str) -> Result<(), String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(());
    }
    let url = url::Url::parse(raw).map_err(|e| format!("{name} is not a valid URL: {e}"))?;
    let host = url.host_str().unwrap_or("");
    let loopback = host == "localhost" || host == "127.0.0.1" || host == "::1";
    if url.scheme() == "https" || (url.scheme() == "http" && (loopback || env_flag("ALLOW_INSECURE_WEBHOOK")))
    {
        Ok(())
    } else {
        Err(format!(
            "{name} must use HTTPS (http is allowed only for loopback or ALLOW_INSECURE_WEBHOOK=1)"
        ))
    }
}

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key)
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| default.to_string())
}

fn split_list_env(key: &str) -> Vec<String> {
    std::env::var(key)
        .unwrap_or_default()
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect()
}

fn resolve_frontend_dir() -> Option<PathBuf> {
    if let Ok(v) = std::env::var("FRONTEND_DIR") {
        if !v.is_empty() {
            return Some(PathBuf::from(v));
        }
    }
    if let Ok(v) = std::env::var("STATIC_DIR") {
        if !v.is_empty() {
            return Some(PathBuf::from(v));
        }
    }
    let def = PathBuf::from("../frontend");
    if def.join("index.html").is_file() {
        return Some(def);
    }
    None
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}

#[tokio::main]
async fn main() {
    let port: u16 = env_or("PORT", "8789").parse().unwrap_or_else(|_| {
        eprintln!("fatal: invalid PORT");
        std::process::exit(1);
    });
    let bind = env_or("BIND", "127.0.0.1");
    let db_path = env_or("DB_PATH", "./data/folio.sqlite");

    // P1-2 fix: fail closed if API_TOKEN is blank whitespace or non-UTF-8; warn if unset.
    let api_token = match std::env::var("API_TOKEN") {
        Err(std::env::VarError::NotPresent) => None,
        Ok(t) if t.is_empty() => None,
        Ok(t) if !t.trim().is_empty() => Some(t),
        _ => {
            eprintln!("fatal: API_TOKEN is set but blank or not valid UTF-8");
            std::process::exit(1);
        }
    };
    if api_token.is_none() {
        if bind_is_loopback(&bind) {
            eprintln!("WARNING: no API_TOKEN configured; API is unauthenticated on loopback {bind}:{port}");
        } else if env_flag("ALLOW_INSECURE_LAN") {
            eprintln!("WARNING: ALLOW_INSECURE_LAN=1; API is unauthenticated on {bind}:{port}");
        } else {
            eprintln!("fatal: API_TOKEN is required when BIND is not loopback (set ALLOW_INSECURE_LAN=1 only for a trusted LAN)");
            std::process::exit(1);
        }
    }
    if let Ok(url) = std::env::var("SYNC_WEBHOOK_URL") {
        if let Err(e) = require_safe_outbound_url("SYNC_WEBHOOK_URL", &url) {
            eprintln!("fatal: {e}");
            std::process::exit(1);
        }
    }

    let store = Arc::new(Store::open(&db_path).unwrap_or_else(|e| {
        eprintln!("fatal: {e}");
        std::process::exit(1);
    }));

    let provider_name = env_or("SYNC_PROVIDER", "fixture");
    let provider: Arc<dyn Provider> = match provider_name.as_str() {
        "xapi" => {
            let env_refresh = std::env::var("X_REFRESH_TOKEN").unwrap_or_default();
            let origin = token_origin(&env_refresh);
            let (mut access, mut refresh) = (
                std::env::var("X_ACCESS_TOKEN").unwrap_or_default(),
                env_refresh,
            );
            if let Some((a, r)) = store.x_tokens(&origin) {
                access = a;
                refresh = r;
            }
            let store_for_save = Arc::clone(&store);
            let origin_for_save = origin.clone();
            let saver = Arc::new(move |a: &str, r: &str| {
                store_for_save.save_x_tokens(&origin_for_save, a, r)
            });
            let x_api_base = env_or("X_API_BASE", "https://api.x.com");
            if let Err(e) = require_safe_outbound_url("X_API_BASE", &x_api_base) {
                eprintln!("fatal: {e}");
                std::process::exit(1);
            }
            let x = XApiProvider::new(
                x_api_base,
                env_or("X_USER_ID", ""),
                env_or("X_FOLDER_ID", ""),
                access,
                refresh,
                std::env::var("X_CLIENT_ID").unwrap_or_default(),
                std::env::var("X_CLIENT_SECRET").unwrap_or_default(),
                Some(saver),
            )
            .unwrap_or_else(|e| {
                eprintln!("fatal xapi init: {e}");
                std::process::exit(1);
            });
            Arc::new(x)
        }
        "fixture" => {
            let path = PathBuf::from(env_or("FIXTURE_PATH", "./fixtures/to-read.fixture.json"));
            Arc::new(FixtureProvider::new(path, Some(live_seed_path(&db_path))))
        }
        other => {
            eprintln!("fatal: SYNC_PROVIDER={other:?} is not one of fixture, xapi");
            std::process::exit(1);
        }
    };

    let min_words: i64 = env_or("SUMMARY_MIN_WORDS", "600")
        .parse()
        .ok()
        .filter(|&v| v > 0)
        .unwrap_or(600);

    let syncer = Arc::new(Syncer::new(Arc::clone(&store), provider, min_words));

    let seed_on_start = env_or("SEED_ON_START", "1") == "1";
    // Fixture seed is local (<2 ms) and kept synchronous so health/benchmarks see seeded rows immediately.
    if seed_on_start && provider_name == "fixture" && store.count().unwrap_or(0) == 0 {
        match syncer.run(false).await {
            Ok(res) => eprintln!("seed sync: added {}", res.added),
            Err(e) => eprintln!("seed sync skipped: {e}"),
        }
    }

    let frontend_dir = resolve_frontend_dir();
    let trusted_origins = split_list_env("TRUSTED_ORIGINS");
    let allowed_hosts = split_list_env("ALLOWED_HOSTS");

    let state = AppState::new(
        Arc::clone(&store),
        Arc::clone(&syncer),
        frontend_dir.clone(),
        api_token,
        trusted_origins,
        allowed_hosts,
    )
    .unwrap_or_else(|e| {
        eprintln!("fatal app init: {e}");
        std::process::exit(1);
    });

    let state = state.with_sync_config(crate::server::SyncConfig {
        webhook_url: std::env::var("SYNC_WEBHOOK_URL").unwrap_or_default().trim().to_string(),
        webhook_secret: std::env::var("SYNC_WEBHOOK_SECRET").unwrap_or_default().trim().to_string(),
        push_token: std::env::var("SYNC_PUSH_TOKEN").unwrap_or_default().trim().to_string(),
        live_seed_path: live_seed_path(&db_path),
    });
    if !state.sync_cfg.webhook_url.is_empty() {
        eprintln!(
            "sync: on-demand webhook mode enabled (secret {})",
            if state.sync_cfg.webhook_secret.is_empty() { "MISSING" } else { "set" }
        );
    }
    eprintln!(
        "sync: seed push endpoint {}",
        if state.sync_cfg.push_token.is_empty() { "disabled (no SYNC_PUSH_TOKEN)" } else { "enabled" }
    );

    let router = build_router(state);
    let listener = tokio::net::TcpListener::bind((bind.as_str(), port))
        .await
        .unwrap_or_else(|e| {
            eprintln!("fatal bind {bind}:{port}: {e}");
            std::process::exit(1);
        });
    let local_addr = listener.local_addr().ok();

    eprintln!(
        "x-to-read {} ({} provider, frontend={:?}) listening on http://{}",
        VERSION,
        syncer.provider.name(),
        frontend_dir,
        local_addr
            .map(|a| a.to_string())
            .unwrap_or_else(|| format!("{bind}:{port}"))
    );

    // P1-6 fix: for network xapi provider, bind listener FIRST and run initial seed sync in background.
    if seed_on_start && provider_name != "fixture" && store.count().unwrap_or(0) == 0 {
        let syncer_bg = Arc::clone(&syncer);
        tokio::spawn(async move {
            match syncer_bg.shared(false).await {
                Ok(res) => eprintln!("background seed sync: added {}", res.added),
                Err(e) => eprintln!("background seed sync skipped: {e}"),
            }
        });
    }

    // P0-2 fix: explicit hyper HTTP/1.1 header read timeout (15s), connection cap (512),
    // and bounded graceful shutdown drain (8s).
    let mut http = hyper::server::conn::http1::Builder::new();
    http.timer(TokioTimer::new())
        .header_read_timeout(Duration::from_secs(15));
    let graceful = GracefulShutdown::new();
    let slots = Arc::new(Semaphore::new(512));
    let mut stop = std::pin::pin!(shutdown_signal());

    loop {
        let permit = tokio::select! {
            p = slots.clone().acquire_owned() => match p {
                Ok(p) => p,
                Err(_) => break,
            },
            _ = &mut stop => break,
        };
        let accepted = tokio::select! {
            r = listener.accept() => r,
            _ = &mut stop => break,
        };
        let (sock, _) = match accepted {
            Ok(pair) => pair,
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        let svc = TowerToHyperService::new(router.clone());
        let conn = graceful.watch(http.serve_connection(TokioIo::new(sock), svc));
        tokio::spawn(async move {
            let _ = conn.await;
            drop(permit);
        });
    }

    drop(listener);
    let _ = tokio::time::timeout(Duration::from_secs(8), graceful.shutdown()).await;

    // P0-1 fix: wait for any in-flight X OAuth token refresh and flush unsaved tokens before WAL checkpoint.
    let _ = tokio::time::timeout(Duration::from_secs(35), syncer.provider.quiesce()).await;

    if let Err(e) = store.checkpoint_wal() {
        eprintln!("wal checkpoint error: {e}");
    }
}
