mod archive;
mod models;
mod provider;
mod server;
mod ssrf;
mod store;
mod sync;

#[cfg(test)]
mod tests;

use crate::archive::{
    ArchiveQueue, Archiver, HttpArchiver, MockArchiver, YtDlpArchiver, is_x_media_url,
};
use crate::models::VERSION;
use crate::provider::{FixtureProvider, Provider, XApiProvider};
use crate::server::{AppState, build_router};
use crate::store::{Store, token_origin};
use crate::sync::Syncer;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::server::graceful::GracefulShutdown;
use hyper_util::service::TowerToHyperService;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{watch, Semaphore};

/// How long open connections may delay a shutdown.
const DRAIN: Duration = Duration::from_secs(10);

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key)
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| default.to_string())
}

fn env_opt(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.trim().is_empty())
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

fn parse_api_token() -> Option<String> {
    match std::env::var("API_TOKEN") {
        Err(std::env::VarError::NotPresent) => None,
        Ok(t) if t.is_empty() => None,
        Ok(t) if !t.trim().is_empty() => Some(t),
        _ => {
            eprintln!("fatal: API_TOKEN is set but blank or not valid UTF-8");
            std::process::exit(1);
        }
    }
}

fn require_safe_outbound_url(name: &str, raw: &str) -> Result<(), String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(());
    }
    let url = url::Url::parse(raw).map_err(|e| format!("{name} is not a valid URL: {e}"))?;
    let host = url.host_str().unwrap_or("");
    let loopback = host == "localhost" || host == "127.0.0.1" || host == "::1";
    if url.scheme() == "https"
        || (url.scheme() == "http" && (loopback || env_flag("ALLOW_INSECURE_WEBHOOK")))
    {
        Ok(())
    } else {
        Err(format!(
            "{name} must use HTTPS (http is allowed only for loopback or ALLOW_INSECURE_WEBHOOK=1)"
        ))
    }
}

fn resolve_frontend_dir() -> Option<PathBuf> {
    if let Some(v) = env_opt("FRONTEND_DIR").or_else(|| env_opt("STATIC_DIR")) {
        return Some(PathBuf::from(v));
    }
    let def = PathBuf::from("../frontend");
    if def.join("index.html").is_file() {
        return Some(def);
    }
    None
}


/// The fixture provider reads a persistent seed under /data so a seed pushed through
/// POST /api/sync/seed survives container restarts. On first start (or after the file is
/// removed) it is initialised from the bundled FIXTURE_PATH.
fn persistent_seed_path() -> PathBuf {
    let bundled = PathBuf::from(env_or("FIXTURE_PATH", "./fixtures/to-watch.fixture.json"));
    let seed = match env_opt("SEED_PATH") {
        Some(p) => PathBuf::from(p),
        None => {
            let data = Path::new("/data");
            if data.is_dir() {
                data.join("to-watch.live.json")
            } else {
                return bundled;
            }
        }
    };
    if !seed.exists() && bundled.exists() && bundled != seed {
        if let Some(parent) = seed.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let tmp = seed.with_extension("json.init");
        match std::fs::copy(&bundled, &tmp).and_then(|_| std::fs::rename(&tmp, &seed)) {
            Ok(_) => eprintln!("seed: initialised {} from {}", seed.display(), bundled.display()),
            Err(e) => {
                eprintln!("seed: could not initialise {} from {}: {e}; reading bundled fixture", seed.display(), bundled.display());
                let _ = std::fs::remove_file(&tmp);
                return bundled;
            }
        }
    }
    seed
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

async fn stopped(mut rx: watch::Receiver<bool>) {
    let _ = rx.wait_for(|stop| *stop).await;
}
#[tokio::main]
async fn main() {
    // Installed first, so a SIGTERM during the seed sync cannot kill a token refresh.
    let (stop_tx, stop_rx) = watch::channel(false);
    tokio::spawn(async move {
        shutdown_signal().await;
        stop_tx.send_replace(true);
    });
    let port = env_or("PORT", "8790");
    let bind = env_or("BIND", "127.0.0.1");
    let db_path = env_or("DB_PATH", "./data/reel.sqlite");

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
                env_or("X_FOLDER_NAME", "To watch"),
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
            let path = persistent_seed_path();
            Arc::new(FixtureProvider { path })
        }
        other => {
            eprintln!("fatal: SYNC_PROVIDER={other:?} is not one of fixture, xapi");
            std::process::exit(1);
        }
    };

    let syncer = Arc::new(Syncer::new(Arc::clone(&store), provider));

    // Contract names first; the pass-2 spellings stay accepted as aliases.
    let dir = env_opt("PLEX_X_VIDEOS_DIR").or_else(|| env_opt("PLEX_ARCHIVE_DIR"));
    let mode = env_opt("PLEX_ARCHIVER")
        .unwrap_or_else(|| if dir.is_some() { "direct" } else { "off" }.to_string());
    let dir = PathBuf::from(dir.unwrap_or_else(|| "./data/plex-x-videos".to_string()));
    let ytdlp = || YtDlpArchiver {
        bin: env_opt("YTDLP_PATH")
            .or_else(|| env_opt("YTDLP_BIN"))
            .unwrap_or_else(|| "yt-dlp".to_string()),
        cookies_file: env_opt("YTDLP_COOKIES_FILE").map(PathBuf::from),
    };
    let archiver: Option<Arc<dyn Archiver>> = match mode.trim() {
        "off" => None,
        "mock" => Some(Arc::new(MockArchiver::default())),
        "direct" | "http" => match HttpArchiver::new(is_x_media_url, Some(ytdlp())) {
            Ok(a) => Some(Arc::new(a)),
            Err(e) => {
                eprintln!("fatal http archiver: {e}");
                std::process::exit(1);
            }
        },
        "ytdlp" | "yt-dlp" => Some(Arc::new(ytdlp())),
        other => {
            eprintln!("fatal: PLEX_ARCHIVER={other:?} is not one of off, mock, direct, ytdlp");
            std::process::exit(1);
        }
    };

    let queue = ArchiveQueue::new(Arc::clone(&store), archiver, Some(dir)).unwrap_or_else(|e| {
        eprintln!("fatal archive queue: {e}");
        std::process::exit(1);
    });

    let frontend_dir = resolve_frontend_dir();
    let api_token = parse_api_token();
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
    let trusted_origins: Vec<String> = std::env::var("TRUSTED_ORIGINS")
        .unwrap_or_default()
        .split_whitespace()
        .map(|s| s.to_string())
        .collect();
    let allowed_hosts: Vec<String> = std::env::var("ALLOWED_HOSTS")
        .unwrap_or_default()
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect();

    let seed_path = if provider_name == "fixture" {
        Some(persistent_seed_path())
    } else {
        env_opt("SEED_PATH").map(PathBuf::from)
    };
    if let Some(url) = env_opt("SYNC_WEBHOOK_URL") {
        if let Err(e) = require_safe_outbound_url("SYNC_WEBHOOK_URL", &url) {
            eprintln!("fatal: {e}");
            std::process::exit(1);
        }
    }
    let sync_cfg = crate::server::SyncConfig {
        webhook_url: env_opt("SYNC_WEBHOOK_URL"),
        webhook_secret: env_opt("SYNC_WEBHOOK_SECRET"),
        push_token: env_opt("SYNC_PUSH_TOKEN"),
        seed_path,
    };
    let webhook_mode = sync_cfg.webhook_url.is_some();
    let state = AppState::new_with_sync(
        Arc::clone(&store),
        Arc::clone(&syncer),
        Arc::clone(&queue),
        frontend_dir.clone(),
        api_token,
        trusted_origins,
        allowed_hosts,
        sync_cfg,
    )
    .unwrap_or_else(|e| {
        eprintln!("fatal app init: {e}");
        std::process::exit(1);
    });

    let router = build_router(state);
    let addr_str = format!("{bind}:{port}");
    let addr: SocketAddr = addr_str.parse().unwrap_or_else(|e| {
        eprintln!("fatal invalid bind addr {addr_str}: {e}");
        std::process::exit(1);
    });
    let listener = tokio::net::TcpListener::bind(addr).await.unwrap_or_else(|e| {
        eprintln!("fatal bind {addr}: {e}");
        std::process::exit(1);
    });

    eprintln!(
        "x-to-watch {} ({} provider, archiver={}, frontend={:?}) listening on http://{}",
        VERSION,
        syncer.provider.name(),
        queue.archiver_name(),
        frontend_dir,
        addr
    );
    eprintln!(
        "sync mode: {} (seed push {})",
        if webhook_mode { "webhook" } else { "local" },
        if env_opt("SYNC_PUSH_TOKEN").is_some() { "enabled" } else { "disabled" }
    );

    // After the bind: a slow or rate-limited X must not keep /api/health down.
    if env_or("SEED_ON_START", "1") == "1" && store.count() == 0 {
        let syncer = Arc::clone(&syncer);
        tokio::spawn(async move {
            match syncer.shared(false).await {
                Ok(res) => eprintln!("seed sync: added {}", res.added),
                Err(e) => eprintln!("seed sync skipped: {e}"),
            }
        });
    }

    let mut http = hyper::server::conn::http1::Builder::new();
    http.timer(TokioTimer::new())
        .header_read_timeout(Duration::from_secs(15));
    let graceful = GracefulShutdown::new();
    let slots = Arc::new(Semaphore::new(512));
    let mut stop = std::pin::pin!(stopped(stop_rx.clone()));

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
    if tokio::time::timeout(DRAIN, graceful.shutdown()).await.is_err() {
        eprintln!("drain deadline reached, dropping open connections");
    }
    queue.shutdown().await;
    // Let a token exchange that already started reach the database (its HTTP timeout is 30 s).
    if tokio::time::timeout(Duration::from_secs(40), syncer.provider.quiesce()).await.is_err() {
        eprintln!("warn: x token refresh still running at exit");
    }
    if let Err(e) = store.checkpoint_wal() {
        eprintln!("wal checkpoint error: {e}");
    }
}
