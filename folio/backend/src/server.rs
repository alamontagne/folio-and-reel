use crate::models::{ListQuery, ProgressPatch, ProgressResponse, VERSION, fmt_time};
use crate::store::Store;
use crate::sync::Syncer;
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use tokio::sync::Mutex as AsyncMutex;

const MAX_BODY_BYTES: usize = 64 * 1024;
const BODY_READ_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_SEED_BODY_BYTES: usize = 16 * 1024 * 1024;
const SEED_BODY_READ_TIMEOUT: Duration = Duration::from_secs(60);
pub const WEBHOOK_COOLDOWN: Duration = Duration::from_secs(20);
const WEBHOOK_TIMEOUT: Duration = Duration::from_secs(15);
const FOLIO_FOLDER_ID: &str = "1000000000000000001";

/// On-demand webhook sync + seed push configuration.
#[derive(Clone, Default)]
pub struct SyncConfig {
    /// When non-empty, POST /api/sync triggers this webhook instead of a local sync
    /// (unless ?local=1).
    pub webhook_url: String,
    pub webhook_secret: String,
    /// Bearer token required by POST /api/sync/seed. Empty => endpoint returns 503.
    pub push_token: String,
    /// Destination for pushed seeds (normally /data/to-read-live-seed.json).
    pub live_seed_path: PathBuf,
}

/// Stripe-style signature: `t=<unix>,v1=<hex hmac_sha256(secret, "<t>.<body>")>`.
pub fn folio_signature(secret: &[u8], t: i64, body: &[u8]) -> String {
    let mac = hmac_sha256(secret, &signed_payload(t, body));
    format!("t={t},v1={}", hex::encode(mac))
}

fn signed_payload(t: i64, body: &[u8]) -> Vec<u8> {
    let mut v = t.to_string().into_bytes();
    v.push(b'.');
    v.extend_from_slice(body);
    v
}

/// HMAC-SHA256 (RFC 2104) built on sha2, avoiding an extra crate.
pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    use sha2::Digest;
    const BLOCK: usize = 64;
    let mut k = [0u8; BLOCK];
    if key.len() > BLOCK {
        let d = Sha256::digest(key);
        k[..32].copy_from_slice(&d);
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; BLOCK];
    let mut opad = [0x5cu8; BLOCK];
    for i in 0..BLOCK {
        ipad[i] ^= k[i];
        opad[i] ^= k[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(msg);
    let ih = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(ih);
    outer.finalize().into()
}

fn ct_eq_str(a: &str, b: &str) -> bool {
    // Compare fixed-length digests so differing lengths do not leak via timing.
    let ha = Sha256::digest(a.as_bytes());
    let hb = Sha256::digest(b.as_bytes());
    bool::from(ha.ct_eq(&hb))
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, tok) = raw.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    Some(tok.trim())
}

pub struct AppState {
    pub store: Arc<Store>,
    pub syncer: Arc<Syncer>,
    pub static_root: Option<PathBuf>,
    pub api_token_hash: Option<[u8; 32]>,
    pub trusted_origins: HashSet<String>,
    pub allowed_hosts: HashSet<String>,
    pub sync_cfg: SyncConfig,
    webhook_last: std::sync::Mutex<Option<Instant>>,
    webhook_client: reqwest::Client,
    seed_write_mu: AsyncMutex<()>,
}

impl AppState {
    pub fn new(
        store: Arc<Store>,
        syncer: Arc<Syncer>,
        static_dir: Option<PathBuf>,
        api_token: Option<String>,
        trusted_origins: Vec<String>,
        allowed_hosts: Vec<String>,
    ) -> Result<Arc<Self>, String> {
        let static_root = match static_dir {
            Some(d) => Some(
                std::fs::canonicalize(&d)
                    .map_err(|e| format!("canonicalize static dir {}: {e}", d.display()))?,
            ),
            None => None,
        };
        let api_token_hash = api_token
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .map(|t| {
                let mut h = Sha256::new();
                h.update(t.as_bytes());
                let out: [u8; 32] = h.finalize().into();
                out
            });
        let trusted_set: HashSet<String> = trusted_origins
            .into_iter()
            .map(|o| o.trim().trim_end_matches('/').to_lowercase())
            .filter(|o| !o.is_empty())
            .collect();
        let allowed_set: HashSet<String> = allowed_hosts
            .into_iter()
            .map(|h| h.trim().trim_matches(['[', ']']).to_ascii_lowercase())
            .filter(|h| !h.is_empty())
            .collect();
        Ok(Arc::new(Self {
            store,
            syncer,
            static_root,
            api_token_hash,
            trusted_origins: trusted_set,
            allowed_hosts: allowed_set,
            sync_cfg: SyncConfig::default(),
            webhook_last: std::sync::Mutex::new(None),
            webhook_client: reqwest::Client::builder()
                .timeout(WEBHOOK_TIMEOUT)
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
            seed_write_mu: AsyncMutex::new(()),
        }))
    }

    fn token_matches_hash(want: &[u8; 32], tok: &str) -> bool {
        let mut h = Sha256::new();
        h.update(tok.as_bytes());
        let got: [u8; 32] = h.finalize().into();
        bool::from(got.ct_eq(want))
    }

    fn cookie_token(headers: &HeaderMap) -> Option<String> {
        let raw = headers.get(header::COOKIE)?.to_str().ok()?;
        for part in raw.split(';') {
            let part = part.trim();
            if let Some(v) = part.strip_prefix("folio_session=") {
                if !v.is_empty() {
                    return Some(v.to_string());
                }
            }
        }
        None
    }

    fn authorized(&self, headers: &HeaderMap) -> bool {
        let Some(want) = self.api_token_hash else {
            return true;
        };
        if let Some(raw) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) {
            if let Some((scheme, tok)) = raw.split_once(' ') {
                if scheme.eq_ignore_ascii_case("bearer") && Self::token_matches_hash(&want, tok.trim())
                {
                    return true;
                }
            }
        }
        if let Some(tok) = Self::cookie_token(headers) {
            return Self::token_matches_hash(&want, &tok);
        }
        false
    }

    // P1-4 fix: reject unknown Host headers (DNS rebinding) when API_TOKEN is unset.
    fn host_allowed(&self, headers: &HeaderMap) -> bool {
        if self.api_token_hash.is_some() {
            return true;
        }
        let Some(raw) = headers.get(header::HOST) else {
            return true;
        };
        let Ok(auth) = axum::http::uri::Authority::try_from(raw.as_bytes()) else {
            return false;
        };
        let h = auth.host().trim_matches(['[', ']']).to_ascii_lowercase();
        h == "localhost" || h.parse::<std::net::IpAddr>().is_ok() || self.allowed_hosts.contains(&h)
    }

    fn check_cross_origin_write(&self, method: &Method, headers: &HeaderMap) -> bool {
        if self.api_token_hash.is_some() {
            return true;
        }
        if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
            return true;
        }
        let origin = headers
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim().trim_end_matches('/').to_lowercase());

        if let Some(ref orig) = origin {
            if self.trusted_origins.contains(orig) {
                return true;
            }
        }

        if let Some(sfs) = headers
            .get("sec-fetch-site")
            .and_then(|v| v.to_str().ok())
        {
            let sfs = sfs.trim().to_ascii_lowercase();
            if sfs != "same-origin" && sfs != "none" {
                return false;
            }
            return true;
        }

        if let Some(ref orig) = origin {
            if orig == "null" {
                return false;
            }
            if let Ok(u) = url::Url::parse(orig) {
                if let Some(host_hdr) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) {
                    let orig_host = match u.port() {
                        Some(p) => format!("{}:{}", u.host_str().unwrap_or(""), p),
                        None => u.host_str().unwrap_or("").to_string(),
                    };
                    if orig_host.eq_ignore_ascii_case(host_hdr.trim()) {
                        return true;
                    }
                }
            }
            return false;
        }
        true
    }
}

pub fn build_router(state: Arc<AppState>) -> Router {
    Router::new().fallback(dispatch).with_state(state)
}

fn is_api_path(p: &str) -> bool {
    p == "/api" || p.starts_with("/api/")
}

fn origin_allowed(origin: &str, headers: &HeaderMap, trusted: &HashSet<String>) -> bool {
    let origin = origin.trim().trim_end_matches('/');
    if origin.is_empty() || origin.eq_ignore_ascii_case("null") {
        return false;
    }
    if trusted.contains(&origin.to_ascii_lowercase()) {
        return true;
    }
    let Ok(url) = url::Url::parse(origin) else {
        return false;
    };
    let Some(host_hdr) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let orig_host = match url.port() {
        Some(p) => format!("{}:{}", url.host_str().unwrap_or(""), p),
        None => url.host_str().unwrap_or("").to_string(),
    };
    orig_host.eq_ignore_ascii_case(host_hdr.trim())
}

fn apply_cors(resp: &mut Response, headers: &HeaderMap, trusted: &HashSet<String>) {
    let h = resp.headers_mut();
    h.insert(header::VARY, HeaderValue::from_static("Origin"));
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        return;
    };
    if !origin_allowed(origin, headers, trusted) {
        return;
    }
    if let Ok(v) = HeaderValue::from_str(origin.trim()) {
        h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, v);
    }
    h.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, POST, PATCH, OPTIONS"),
    );
    h.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("Content-Type, Authorization"),
    );
}

fn apply_security_headers(resp: &mut Response, no_referrer: bool) {
    let h = resp.headers_mut();
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static(if no_referrer {
            "no-referrer"
        } else {
            "strict-origin-when-cross-origin"
        }),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; font-src 'self'; img-src 'self' data: blob:; connect-src 'self'; media-src 'self'; frame-ancestors 'none'; base-uri 'self'; form-action 'self'",
        ),
    );
}

fn compressible(resp: &Response) -> bool {
    let Some(ct) = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let ct = ct.to_ascii_lowercase();
    ct.starts_with("text/")
        || ct.starts_with("application/json")
        || ct.starts_with("application/javascript")
        || ct.starts_with("application/manifest+json")
        || ct.contains("javascript")
        || ct.contains("webmanifest")
}

async fn finish_response(resp: Response, req_headers: &HeaderMap) -> Response {
    if resp.status() == StatusCode::PARTIAL_CONTENT || resp.headers().contains_key(header::CONTENT_RANGE)
    {
        return resp;
    }
    let wants_gzip = req_headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().split(',').any(|p| p.trim().starts_with("gzip")));
    if !wants_gzip || !compressible(&resp) || resp.headers().contains_key(header::CONTENT_ENCODING) {
        return resp;
    }
    let (parts, body) = resp.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, 16 * 1024 * 1024).await else {
        return Response::from_parts(parts, Body::empty());
    };
    if bytes.len() < 256 {
        return Response::from_parts(parts, Body::from(bytes));
    }
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    if std::io::Write::write_all(&mut encoder, &bytes).is_err() {
        return Response::from_parts(parts, Body::from(bytes));
    }
    let Ok(gz) = encoder.finish() else {
        return Response::from_parts(parts, Body::from(bytes));
    };
    let mut out = Response::from_parts(parts, Body::from(gz));
    out.headers_mut()
        .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    out.headers_mut().remove(header::CONTENT_LENGTH);
    out.headers_mut().insert(
        header::VARY,
        HeaderValue::from_static("Accept-Encoding, Origin"),
    );
    out
}

fn json_bytes_resp(status: StatusCode, body: Bytes) -> Response {
    let mut resp = Response::new(Body::from(body));
    *resp.status_mut() = status;
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    resp
}

fn json_val_resp<T: serde::Serialize>(status: StatusCode, val: &T) -> Response {
    match serde_json::to_vec(val) {
        Ok(v) => json_bytes_resp(status, Bytes::from(v)),
        Err(_) => err_resp(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "could not encode response",
        ),
    }
}

fn err_resp(status: StatusCode, code: &str, msg: &str) -> Response {
    #[derive(serde::Serialize)]
    struct ErrBody<'a> {
        code: &'a str,
        message: &'a str,
    }
    #[derive(serde::Serialize)]
    struct Wrap<'a> {
        error: ErrBody<'a>,
    }
    let body = serde_json::to_vec(&Wrap {
        error: ErrBody { code, message: msg },
    })
    .unwrap_or_else(|_| {
        br#"{"error":{"code":"internal","message":"encode error"}}"#.to_vec()
    });
    json_bytes_resp(status, Bytes::from(body))
}

fn method_not_allowed(allow: &'static str) -> Response {
    let mut resp = err_resp(
        StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
        &format!("use {allow}"),
    );
    resp.headers_mut()
        .insert(header::ALLOW, HeaderValue::from_static(allow));
    resp
}

// P0-2 fix: enforce bounded read timeout as well as max size cap on request bodies.
async fn read_limited_body(body: Body) -> Result<Bytes, Response> {
    match tokio::time::timeout(BODY_READ_TIMEOUT, axum::body::to_bytes(body, MAX_BODY_BYTES)).await
    {
        Ok(Ok(b)) => Ok(b),
        Ok(Err(_)) => Err(err_resp(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "request body too large or unreadable",
        )),
        Err(_) => Err(err_resp(
            StatusCode::REQUEST_TIMEOUT,
            "bad_request",
            "request body read timed out",
        )),
    }
}

async fn dispatch(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let path = req.uri().path().to_string();
    let headers = req.headers().clone();
    let trusted = state.trusted_origins.clone();
    let mut resp = if is_api_path(&path) {
        let mut resp = handle_api(state, req, &path).await;
        apply_cors(&mut resp, &headers, &trusted);
        resp
    } else {
        handle_static(state, req, &path).await
    };
    apply_security_headers(&mut resp, false);
    finish_response(resp, &headers).await
}

async fn handle_api(state: Arc<AppState>, req: Request, path: &str) -> Response {
    let method = req.method().clone();
    if method == Method::OPTIONS {
        return StatusCode::NO_CONTENT.into_response();
    }
    // The seed push authenticates with its own SYNC_PUSH_TOKEN and may arrive via the
    // public edge hostname, so it is exempt from the app API_TOKEN / host checks.
    if path != "/api/health" && path != "/api/sync/seed" && path != "/api/session" {
        if !state.host_allowed(req.headers()) {
            return err_resp(StatusCode::FORBIDDEN, "forbidden", "untrusted host header");
        }
        if !state.authorized(req.headers()) {
            let mut resp = err_resp(
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "missing or invalid bearer token",
            );
            resp.headers_mut().insert(
                header::WWW_AUTHENTICATE,
                HeaderValue::from_static("Bearer"),
            );
            return resp;
        }
    }
    if !state.check_cross_origin_write(&method, req.headers()) {
        return err_resp(
            StatusCode::FORBIDDEN,
            "forbidden",
            "cross-origin write blocked",
        );
    }

    match path {
        "/api/health" => handle_health(&state, &method),
        "/api/sync" => {
            let query = req.uri().query().map(|q| q.to_string());
            handle_sync(&state, &method, query.as_deref(), req.into_body()).await
        }
        "/api/sync/seed" => {
            let (parts, body) = req.into_parts();
            handle_sync_seed(&state, &method, &parts.headers, body).await
        }
        "/api/session" => {
            let headers = req.headers().clone();
            handle_session(&state, &method, &headers, req.into_body()).await
        }
        "/api/media" => handle_media(&state, &method, req.uri().query()).await,
        "/api/articles" => handle_articles(&state, &method, req.uri().query()),
        "/api/articles/import" => handle_import(&state, &method, req.into_body()).await,
        "/api/history" => handle_history(&state, &method, req.uri().query()),
        "/api/stats" => handle_stats(&state, &method),
        p if p.starts_with("/api/articles/") => {
            handle_article_route(&state, &method, p, req.into_body()).await
        }
        _ => err_resp(StatusCode::NOT_FOUND, "not_found", "no such endpoint"),
    }
}

fn handle_health(state: &AppState, method: &Method) -> Response {
    if !matches!(*method, Method::GET | Method::HEAD) {
        return method_not_allowed("GET");
    }
    let n = match state.store.count() {
        Ok(n) => n,
        Err(e) => {
            eprintln!("health: {e}");
            return err_resp(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "database unavailable",
            );
        }
    };
    if *method == Method::HEAD {
        let mut resp = Response::new(Body::empty());
        *resp.status_mut() = StatusCode::OK;
        resp.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json; charset=utf-8"),
        );
        return resp;
    }
    #[derive(serde::Serialize)]
    struct Health<'a> {
        status: &'a str,
        service: &'a str,
        version: &'a str,
        r#impl: &'a str,
        provider: &'a str,
        articles: usize,
        last_synced_at: Option<String>,
        time: String,
    }
    json_val_resp(
        StatusCode::OK,
        &Health {
            status: "ok",
            service: "x-to-read",
            version: VERSION,
            r#impl: "rust",
            provider: state.syncer.provider.name(),
            articles: n,
            last_synced_at: state.store.meta("last_sync_at"),
            time: fmt_time(Utc::now()),
        },
    )
}

fn query_flag(query: Option<&str>, name: &str) -> bool {
    let Some(q) = query else { return false };
    url::form_urlencoded::parse(q.as_bytes()).any(|(k, v)| k == name && (v == "1" || v == "true"))
}

async fn handle_sync(
    state: &Arc<AppState>,
    method: &Method,
    query: Option<&str>,
    body: Body,
) -> Response {
    if *method != Method::POST {
        return method_not_allowed("POST");
    }
    let webhook_mode =
        !state.sync_cfg.webhook_url.trim().is_empty() && !query_flag(query, "local");
    if webhook_mode {
        // Still validate the body the same way as local mode.
        let bytes = match read_limited_body(body).await {
            Ok(b) => b,
            Err(r) => return r,
        };
        if !bytes.iter().all(|b| b.is_ascii_whitespace())
            && serde_json::from_slice::<serde_json::Value>(&bytes).is_err()
        {
            return err_resp(StatusCode::BAD_REQUEST, "bad_request", "body must be JSON");
        }
        return trigger_webhook(state).await;
    }
    handle_sync_local(state, method, body).await
}

async fn trigger_webhook(state: &Arc<AppState>) -> Response {
    let last_synced_at = state.store.meta("last_sync_at");
    if state.sync_cfg.webhook_secret.trim().is_empty() {
        return err_resp(
            StatusCode::SERVICE_UNAVAILABLE,
            "webhook_not_configured",
            "SYNC_WEBHOOK_SECRET is not configured",
        );
    }
    // Cooldown check + reservation under one lock so concurrent taps fire once.
    {
        let mut guard = state.webhook_last.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(prev) = *guard {
            let elapsed = prev.elapsed();
            if elapsed < WEBHOOK_COOLDOWN {
                let retry = (WEBHOOK_COOLDOWN - elapsed).as_secs_f64().ceil() as u64;
                return json_val_resp(
                    StatusCode::OK,
                    &serde_json::json!({
                        "ok": true,
                        "mode": "webhook",
                        "triggered": false,
                        "cooldown": true,
                        "retry_after_sec": retry.max(1),
                        "last_synced_at": last_synced_at,
                    }),
                );
            }
        }
        *guard = Some(Instant::now());
    }

    let now = Utc::now().timestamp();
    let body = serde_json::to_vec(&serde_json::json!({
        "source": "folio",
        "folder_id": FOLIO_FOLDER_ID,
        "triggered_at": now,
    }))
    .unwrap_or_default();
    let sig = folio_signature(state.sync_cfg.webhook_secret.trim().as_bytes(), now, &body);
    let sent = state
        .webhook_client
        .post(state.sync_cfg.webhook_url.trim())
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .header("X-Folio-Signature", sig)
        .body(body)
        .send()
        .await;
    let failure = match sent {
        Ok(resp) if resp.status().is_success() => None,
        Ok(resp) => Some(format!("webhook returned HTTP {}", resp.status().as_u16())),
        Err(e) => Some(format!(
            "webhook request failed: {}",
            if e.is_timeout() { "timeout" } else if e.is_connect() { "connect error" } else { "request error" }
        )),
    };
    if let Some(msg) = failure {
        // Release the cooldown so the user can retry immediately.
        *state.webhook_last.lock().unwrap_or_else(|e| e.into_inner()) = None;
        eprintln!("sync webhook: {msg}");
        return err_resp(StatusCode::BAD_GATEWAY, "webhook_failed", &msg);
    }
    json_val_resp(
        StatusCode::OK,
        &serde_json::json!({
            "ok": true,
            "mode": "webhook",
            "triggered": true,
            "last_synced_at": last_synced_at,
            "cooldown_sec": WEBHOOK_COOLDOWN.as_secs(),
        }),
    )
}

async fn read_seed_body(body: Body) -> Result<Bytes, Response> {
    match tokio::time::timeout(
        SEED_BODY_READ_TIMEOUT,
        axum::body::to_bytes(body, MAX_SEED_BODY_BYTES),
    )
    .await
    {
        Ok(Ok(b)) => Ok(b),
        Ok(Err(_)) => Err(err_resp(
            StatusCode::PAYLOAD_TOO_LARGE,
            "bad_request",
            "seed body too large (max 16 MiB) or unreadable",
        )),
        Err(_) => Err(err_resp(
            StatusCode::REQUEST_TIMEOUT,
            "bad_request",
            "request body read timed out",
        )),
    }
}

fn write_atomic(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let dir = dest.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let tmp = dir.join(format!(
        ".{}.{}.tmp",
        dest.file_name().and_then(|n| n.to_str()).unwrap_or("seed"),
        std::process::id()
    ));
    let res = (|| -> std::io::Result<()> {
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::rename(&tmp, dest)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dest, std::fs::Permissions::from_mode(0o600));
        }
        if let Ok(d) = std::fs::File::open(dir) {
            let _ = d.sync_all();
        }
        Ok(())
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res.map_err(|e| format!("write seed {}: {e}", dest.display()))
}

async fn handle_sync_seed(
    state: &Arc<AppState>,
    method: &Method,
    headers: &HeaderMap,
    body: Body,
) -> Response {
    if *method != Method::POST {
        return method_not_allowed("POST");
    }
    let want = state.sync_cfg.push_token.trim();
    if want.is_empty() {
        return err_resp(
            StatusCode::SERVICE_UNAVAILABLE,
            "not_configured",
            "SYNC_PUSH_TOKEN is not configured",
        );
    }
    let ok = bearer_token(headers).is_some_and(|t| ct_eq_str(t, want));
    if !ok {
        let mut resp = err_resp(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "missing or invalid push token",
        );
        resp.headers_mut()
            .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        return resp;
    }
    let bytes = match read_seed_body(body).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let items = match crate::provider::validate_seed(&bytes) {
        Ok(n) => n,
        Err(e) => return err_resp(StatusCode::BAD_REQUEST, "bad_request", &format!("invalid seed: {e}")),
    };
    let _guard = state.seed_write_mu.lock().await;
    let dest = state.sync_cfg.live_seed_path.clone();
    if dest.as_os_str().is_empty() {
        return err_resp(StatusCode::INTERNAL_SERVER_ERROR, "internal", "live seed path not configured");
    }
    let to_write = bytes.clone();
    match tokio::task::spawn_blocking(move || write_atomic(&dest, &to_write)).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            eprintln!("seed push: {e}");
            return err_resp(StatusCode::INTERNAL_SERVER_ERROR, "internal", "could not store seed");
        }
        Err(_) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, "internal", "seed write task failed"),
    }
    match state.syncer.shared(true).await {
        Ok(res) => {
            let mut v = serde_json::to_value(&res).unwrap_or_else(|_| serde_json::json!({}));
            if let Some(o) = v.as_object_mut() {
                o.insert("seed_items".into(), serde_json::json!(items));
                o.insert("last_synced_at".into(), serde_json::json!(state.store.meta("last_sync_at")));
            }
            json_val_resp(StatusCode::OK, &v)
        }
        Err(e) => {
            eprintln!("seed push sync failed: {e}");
            err_resp(StatusCode::BAD_GATEWAY, "sync_failed", &e)
        }
    }
}

async fn handle_sync_local(state: &Arc<AppState>, method: &Method, body: Body) -> Response {
    if *method != Method::POST {
        return method_not_allowed("POST");
    }
    #[derive(Deserialize, Default)]
    struct SyncReq {
        #[serde(default)]
        full: bool,
    }
    let bytes = match read_limited_body(body).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let req_body = if bytes.iter().all(|b| b.is_ascii_whitespace()) {
        SyncReq::default()
    } else {
        match serde_json::from_slice::<SyncReq>(&bytes) {
            Ok(v) => v,
            Err(_) => {
                return err_resp(StatusCode::BAD_REQUEST, "bad_request", "body must be JSON")
            }
        }
    };
    match state.syncer.shared(req_body.full).await {
        Ok(res) => json_val_resp(StatusCode::OK, &res),
        Err(e) => {
            eprintln!("sync failed: {e}");
            err_resp(StatusCode::BAD_GATEWAY, "sync_failed", &e)
        }
    }
}

fn parse_query_map(query: Option<&str>) -> HashMap<String, String> {
    let mut map = HashMap::new();
    if let Some(q) = query {
        for (k, v) in url::form_urlencoded::parse(q.as_bytes()) {
            map.entry(k.into_owned()).or_insert_with(|| v.into_owned());
        }
    }
    map
}

fn parse_int_param(
    params: &HashMap<String, String>,
    name: &str,
    def: usize,
    min: usize,
    max: usize,
) -> Result<usize, String> {
    let Some(v) = params.get(name) else {
        return Ok(def);
    };
    if v.is_empty() {
        return Ok(def);
    }
    match v.parse::<isize>() {
        Ok(n) if n >= min as isize && n <= max as isize => Ok(n as usize),
        _ => Err(format!(
            "{name} must be an integer between {min} and {max}"
        )),
    }
}

fn handle_articles(state: &AppState, method: &Method, query: Option<&str>) -> Response {
    if *method != Method::GET {
        return method_not_allowed("GET");
    }
    if query.is_none_or(|q| q.is_empty()) {
        return match state.store.list_json(&ListQuery::default()) {
            Ok(b) => json_bytes_resp(StatusCode::OK, b),
            Err(e) => {
                eprintln!("GET /api/articles: {e}");
                err_resp(StatusCode::INTERNAL_SERVER_ERROR, "internal", "internal error")
            }
        };
    }

    let params = parse_query_map(query);
    let q_str = params.get("q").cloned().unwrap_or_default();
    if q_str.chars().count() > 200 {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "q must be at most 200 characters",
        );
    }
    let content_type = params.get("content_type").cloned().unwrap_or_default();
    if !content_type.is_empty()
        && !matches!(
            content_type.as_str(),
            "x_article" | "long_post" | "post" | "external_link" | "thread"
        )
    {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "unknown content_type",
        );
    }
    let status = params.get("status").cloned().unwrap_or_default();
    if !matches!(
        status.as_str(),
        "" | "all" | "open" | "unread" | "reading" | "done"
    ) {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "status must be unread, reading, done, open or all",
        );
    }
    let sort = params
        .get("sort")
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| "published_at".to_string());
    if !matches!(
        sort.as_str(),
        "published_at" | "bookmarked_at" | "title" | "read_time_min" | "progress"
    ) {
        return err_resp(StatusCode::BAD_REQUEST, "bad_request", "unknown sort");
    }
    let order = params
        .get("order")
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| "desc".to_string());
    if order != "asc" && order != "desc" {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "order must be asc or desc",
        );
    }
    let limit = match parse_int_param(&params, "limit", 100, 1, 500) {
        Ok(v) => v,
        Err(msg) => return err_resp(StatusCode::BAD_REQUEST, "bad_request", &msg),
    };
    let offset = match parse_int_param(&params, "offset", 0, 0, 1_000_000) {
        Ok(v) => v,
        Err(msg) => return err_resp(StatusCode::BAD_REQUEST, "bad_request", &msg),
    };

    let lq = ListQuery {
        status: if status.is_empty() {
            "all".to_string()
        } else {
            status
        },
        sort,
        order,
        limit,
        offset,
        content_type,
        q: q_str,
    };
    match state.store.list_json(&lq) {
        Ok(b) => json_bytes_resp(StatusCode::OK, b),
        Err(e) => {
            eprintln!("GET /api/articles: {e}");
            err_resp(StatusCode::INTERNAL_SERVER_ERROR, "internal", "internal error")
        }
    }
}

async fn handle_article_route(
    state: &Arc<AppState>,
    method: &Method,
    path: &str,
    body: Body,
) -> Response {
    let rest = path.strip_prefix("/api/articles/").unwrap_or("");
    let trimmed = rest.trim_matches('/');
    if trimmed.is_empty() {
        return err_resp(StatusCode::NOT_FOUND, "not_found", "no such article route");
    }
    let parts: Vec<&str> = trimmed.split('/').collect();
    if parts.len() > 2 || parts[0].is_empty() {
        return err_resp(StatusCode::NOT_FOUND, "not_found", "no such article route");
    }
    let id = parts[0].to_string();
    if !valid_id(&id) {
        return err_resp(StatusCode::NOT_FOUND, "not_found", "article not found");
    }
    let action = parts.get(1).copied().unwrap_or("");

    match action {
        "" => {
            if *method != Method::GET {
                return method_not_allowed("GET");
            }
            match state.store.get_detail_json(&id) {
                Ok(Some(b)) => json_bytes_resp(StatusCode::OK, b),
                Ok(None) => err_resp(StatusCode::NOT_FOUND, "not_found", "article not found"),
                Err(e) => {
                    eprintln!("GET /api/articles/{id}: {e}");
                    err_resp(StatusCode::INTERNAL_SERVER_ERROR, "internal", "internal error")
                }
            }
        }
        "progress" => {
            if *method != Method::PATCH {
                return method_not_allowed("PATCH");
            }
            let bytes = match read_limited_body(body).await {
                Ok(b) => b,
                Err(r) => return r,
            };
            let mut patch: ProgressPatch = match serde_json::from_slice(&bytes) {
                Ok(p) => p,
                Err(_) => {
                    return err_resp(StatusCode::BAD_REQUEST, "bad_request", "body must be JSON")
                }
            };
            if patch.scroll_progress.is_none()
                && patch.scroll_y.is_none()
                && patch.paragraph_index.is_none()
            {
                return err_resp(
                    StatusCode::BAD_REQUEST,
                    "bad_request",
                    "send at least one of scroll_progress, scroll_y, paragraph_index",
                );
            }
            if let Some(v) = patch.scroll_progress {
                if !v.is_finite() || v < -0.001 || v > 1.001 {
                    return err_resp(
                        StatusCode::BAD_REQUEST,
                        "bad_request",
                        "scroll_progress must be between 0 and 1",
                    );
                }
                patch.scroll_progress = Some(v.clamp(0.0, 1.0));
            }
            if patch.scroll_y.is_some_and(|v| v < 0)
                || patch.paragraph_index.is_some_and(|v| v < 0)
            {
                return err_resp(
                    StatusCode::BAD_REQUEST,
                    "bad_request",
                    "scroll_y and paragraph_index must be >= 0",
                );
            }
            let store = Arc::clone(&state.store);
            let id_c = id.clone();
            let res = tokio::task::spawn_blocking(move || store.save_progress(&id_c, patch, Utc::now())).await;
            match res {
                Ok(Ok(Some((article, auto_completed)))) => json_val_resp(
                    StatusCode::OK,
                    &ProgressResponse {
                        article,
                        auto_completed,
                    },
                ),
                Ok(Ok(None)) => err_resp(StatusCode::NOT_FOUND, "not_found", "article not found"),
                Ok(Err(e)) => {
                    eprintln!("PATCH /api/articles/{id}/progress: {e}");
                    err_resp(StatusCode::INTERNAL_SERVER_ERROR, "internal", "internal error")
                }
                Err(e) => {
                    eprintln!("PATCH /api/articles/{id}/progress join: {e}");
                    err_resp(StatusCode::INTERNAL_SERVER_ERROR, "internal", "internal error")
                }
            }
        }
        "done" => {
            if *method != Method::POST {
                return method_not_allowed("POST");
            }
            #[derive(Deserialize, Default)]
            struct DoneReq {
                #[serde(default)]
                reason: String,
            }
            let bytes = match read_limited_body(body).await {
                Ok(b) => b,
                Err(r) => return r,
            };
            let req_body = if bytes.iter().all(|b| b.is_ascii_whitespace()) {
                DoneReq::default()
            } else {
                match serde_json::from_slice::<DoneReq>(&bytes) {
                    Ok(v) => v,
                    Err(_) => {
                        return err_resp(
                            StatusCode::BAD_REQUEST,
                            "bad_request",
                            "body must be JSON",
                        )
                    }
                }
            };
            if !req_body.reason.is_empty()
                && req_body.reason != "finished"
                && req_body.reason != "marked_done"
            {
                return err_resp(
                    StatusCode::BAD_REQUEST,
                    "bad_request",
                    "reason must be finished or marked_done",
                );
            }
            let store = Arc::clone(&state.store);
            let id_c = id.clone();
            let reason = req_body.reason;
            let res = tokio::task::spawn_blocking(move || store.mark_done(&id_c, &reason, Utc::now())).await;
            match res {
                Ok(Ok(Some(a))) => json_val_resp(StatusCode::OK, &a),
                Ok(Ok(None)) => err_resp(StatusCode::NOT_FOUND, "not_found", "article not found"),
                Ok(Err(e)) => {
                    eprintln!("POST /api/articles/{id}/done: {e}");
                    err_resp(StatusCode::INTERNAL_SERVER_ERROR, "internal", "internal error")
                }
                Err(e) => {
                    eprintln!("POST /api/articles/{id}/done join: {e}");
                    err_resp(StatusCode::INTERNAL_SERVER_ERROR, "internal", "internal error")
                }
            }
        }
        "queue" => {
            if *method != Method::PATCH && *method != Method::POST {
                return method_not_allowed("PATCH");
            }
            let bytes = match read_limited_body(body).await {
                Ok(b) => b,
                Err(r) => return r,
            };
            let patch: crate::models::QueuePatch = match serde_json::from_slice(&bytes) {
                Ok(p) => p,
                Err(_) => return err_resp(StatusCode::BAD_REQUEST, "bad_request", "body must be JSON"),
            };
            let store = Arc::clone(&state.store);
            let id_c = id.clone();
            let res = tokio::task::spawn_blocking(move || store.set_queue(&id_c, patch, Utc::now())).await;
            match res {
                Ok(Ok(Some(a))) => json_val_resp(StatusCode::OK, &a),
                Ok(Ok(None)) => err_resp(StatusCode::NOT_FOUND, "not_found", "article not found"),
                Ok(Err(e)) => {
                    eprintln!("queue patch {id}: {e}");
                    err_resp(StatusCode::INTERNAL_SERVER_ERROR, "internal", "internal error")
                }
                Err(_) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, "internal", "internal error"),
            }
        }
        "reopen" => {
            if *method != Method::POST {
                return method_not_allowed("POST");
            }
            let store = Arc::clone(&state.store);
            let id_c = id.clone();
            let res = tokio::task::spawn_blocking(move || store.reopen(&id_c, Utc::now())).await;
            match res {
                Ok(Ok(Some(a))) => json_val_resp(StatusCode::OK, &a),
                Ok(Ok(None)) => err_resp(StatusCode::NOT_FOUND, "not_found", "article not found"),
                Ok(Err(e)) => {
                    eprintln!("POST /api/articles/{id}/reopen: {e}");
                    err_resp(StatusCode::INTERNAL_SERVER_ERROR, "internal", "internal error")
                }
                Err(e) => {
                    eprintln!("POST /api/articles/{id}/reopen join: {e}");
                    err_resp(StatusCode::INTERNAL_SERVER_ERROR, "internal", "internal error")
                }
            }
        }
        _ => err_resp(StatusCode::NOT_FOUND, "not_found", "no such article route"),
    }
}

fn handle_history(state: &AppState, method: &Method, query: Option<&str>) -> Response {
    if *method != Method::GET {
        return method_not_allowed("GET");
    }
    let params = parse_query_map(query);
    let limit = match parse_int_param(&params, "limit", 50, 1, 500) {
        Ok(v) => v,
        Err(msg) => return err_resp(StatusCode::BAD_REQUEST, "bad_request", &msg),
    };
    let offset = match parse_int_param(&params, "offset", 0, 0, 1_000_000) {
        Ok(v) => v,
        Err(msg) => return err_resp(StatusCode::BAD_REQUEST, "bad_request", &msg),
    };
    let reason = params.get("reason").cloned().unwrap_or_default();
    if !reason.is_empty() && reason != "finished" && reason != "marked_done" {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "reason must be finished or marked_done",
        );
    }
    match state.store.history_json(limit, offset, &reason) {
        Ok(b) => json_bytes_resp(StatusCode::OK, b),
        Err(e) => {
            eprintln!("GET /api/history: {e}");
            err_resp(StatusCode::INTERNAL_SERVER_ERROR, "internal", "internal error")
        }
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn media_cache_dir() -> PathBuf {
    std::env::var("MEDIA_CACHE_DIR")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("./data/media-cache"))
}

fn session_cookie(name: &str, token: &str) -> String {
    format!("{name}={token}; Path=/; HttpOnly; SameSite=Lax")
}

async fn handle_session(
    state: &Arc<AppState>,
    method: &Method,
    headers: &HeaderMap,
    body: Body,
) -> Response {
    if *method != Method::POST {
        return method_not_allowed("POST");
    }
    let Some(want) = state.api_token_hash else {
        return json_val_resp(StatusCode::OK, &serde_json::json!({"ok": true, "auth": "open"}));
    };
    let mut token = bearer_token(headers).unwrap_or("").to_string();
    if token.is_empty() {
        if let Ok(bytes) = read_limited_body(body).await {
            if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                token = v.get("token").and_then(|t| t.as_str()).unwrap_or("").to_string();
            }
        }
    }
    if token.is_empty() || !AppState::token_matches_hash(&want, token.trim()) {
        return err_resp(StatusCode::UNAUTHORIZED, "unauthorized", "missing or invalid bearer token");
    }
    let mut resp = json_val_resp(StatusCode::OK, &serde_json::json!({"ok": true}));
    if let Ok(v) = HeaderValue::from_str(&session_cookie("folio_session", token.trim())) {
        resp.headers_mut().insert(header::SET_COOKIE, v);
    }
    resp
}

async fn handle_media(state: &Arc<AppState>, method: &Method, query: Option<&str>) -> Response {
    if !matches!(*method, Method::GET | Method::HEAD) {
        return method_not_allowed("GET");
    }
    let _ = state;
    let url = query
        .unwrap_or("")
        .split('&')
        .find_map(|p| p.strip_prefix("url=").or_else(|| p.strip_prefix("u=")))
        .map(|s| urlencoding_decode(s))
        .unwrap_or_default();
    if !crate::ssrf::is_ordinary_http_url(&url) {
        return err_resp(StatusCode::BAD_REQUEST, "bad_request", "url must be http(s)");
    }
    let dir = media_cache_dir();
    let _ = std::fs::create_dir_all(&dir);
    let key = crate::ssrf::media_cache_key(&url);
    let bin = dir.join(format!("{key}.bin"));
    let meta = dir.join(format!("{key}.type"));
    if bin.is_file() {
        if let Ok(bytes) = tokio::fs::read(&bin).await {
            let ctype = std::fs::read_to_string(&meta).unwrap_or_else(|_| "image/jpeg".into());
            return bytes_resp(&ctype, bytes);
        }
    }
    match crate::ssrf::fetch_public(&url, crate::ssrf::MAX_IMAGE_BYTES).await {
        Ok(fetched) => {
            if !fetched.content_type.to_ascii_lowercase().starts_with("image/")
                && !fetched.content_type.to_ascii_lowercase().contains("octet-stream")
            {
                return err_resp(StatusCode::BAD_REQUEST, "bad_request", "not an image");
            }
            let _ = tokio::fs::write(&bin, &fetched.bytes).await;
            let _ = tokio::fs::write(&meta, fetched.content_type.as_bytes()).await;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o600));
            }
            bytes_resp(&fetched.content_type, fetched.bytes)
        }
        Err(e) => err_resp(StatusCode::BAD_GATEWAY, "fetch_failed", &e),
    }
}

fn urlencoding_decode(s: &str) -> String {
    let mut out = Vec::new();
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or(""), 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn bytes_resp(ctype: &str, bytes: Vec<u8>) -> Response {
    let mut resp = Response::new(Body::from(bytes));
    *resp.status_mut() = StatusCode::OK;
    if let Ok(v) = HeaderValue::from_str(ctype) {
        resp.headers_mut().insert(header::CONTENT_TYPE, v);
    }
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=86400"));
    resp
}

async fn handle_import(state: &Arc<AppState>, method: &Method, body: Body) -> Response {
    if *method != Method::POST {
        return method_not_allowed("POST");
    }
    let bytes = match read_limited_body(body).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    #[derive(Deserialize)]
    struct ImportBody {
        url: String,
    }
    let req: ImportBody = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(_) => return err_resp(StatusCode::BAD_REQUEST, "bad_request", "body must be JSON with url"),
    };
    if !crate::ssrf::is_ordinary_http_url(&req.url) {
        return err_resp(StatusCode::BAD_REQUEST, "bad_request", "url must be http(s)");
    }
    let fetched = match crate::ssrf::fetch_public(&req.url, crate::ssrf::MAX_ARTICLE_BYTES).await {
        Ok(f) => f,
        Err(e) => return err_resp(StatusCode::BAD_GATEWAY, "fetch_failed", &e),
    };
    let html = String::from_utf8_lossy(&fetched.bytes);
    let extracted = crate::extract::extract_article(&html, &req.url);
    if extracted.body_text.split_whitespace().count() < 40 {
        return err_resp(
            StatusCode::UNPROCESSABLE_ENTITY,
            "unreadable",
            "could not extract a readable article",
        );
    }
    let id = format!("imp_{}", &crate::ssrf::media_cache_key(&fetched.url)[..16]);
    let blocks_json = serde_json::to_string(&extracted.blocks).unwrap_or_else(|_| "[]".into());
    let store = Arc::clone(&state.store);
    let title = extracted.title.clone();
    let body_text = extracted.body_text.clone();
    let source = fetched.url.clone();
    match tokio::task::spawn_blocking(move || {
        store.insert_imported(&id, &title, &source, &body_text, &blocks_json, Utc::now())
    })
    .await
    {
        Ok(Ok(article)) => json_val_resp(StatusCode::OK, &article),
        Ok(Err(e)) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, "internal", &e),
        Err(_) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, "internal", "import failed"),
    }
}

fn handle_stats(state: &AppState, method: &Method) -> Response {
    if *method != Method::GET {
        return method_not_allowed("GET");
    }
    match state.store.stats_json() {
        Ok(b) => json_bytes_resp(StatusCode::OK, b),
        Err(e) => {
            eprintln!("GET /api/stats: {e}");
            err_resp(StatusCode::INTERNAL_SERVER_ERROR, "internal", "internal error")
        }
    }
}

fn content_type_for(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("html") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("webmanifest") => "application/manifest+json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn has_hidden_component(root: &Path, canon: &Path) -> bool {
    if let Ok(rel) = canon.strip_prefix(root) {
        for comp in rel.components() {
            if let Component::Normal(seg) = comp {
                if seg.to_string_lossy().starts_with('.') {
                    return true;
                }
            }
        }
    }
    false
}

fn static_etag(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    format!("\"{}\"", hex::encode(&digest[..8]))
}

fn if_none_match(headers: &HeaderMap, etag: &str) -> bool {
    headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|p| p.trim() == etag || p.trim() == "*"))
}

fn not_modified(etag: &str) -> Response {
    let mut resp = Response::new(Body::empty());
    *resp.status_mut() = StatusCode::NOT_MODIFIED;
    if let Ok(v) = HeaderValue::from_str(etag) {
        resp.headers_mut().insert(header::ETAG, v);
    }
    resp
}

async fn handle_static(state: Arc<AppState>, req: Request, raw_path: &str) -> Response {
    let Some(ref root) = state.static_root else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !matches!(*req.method(), Method::GET | Method::HEAD) {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    if raw_path.contains('\0') || raw_path.contains('\\') {
        return StatusCode::NOT_FOUND.into_response();
    }

    let rel_str = raw_path.trim_start_matches('/');
    let mut clean_rel = PathBuf::new();
    for comp in Path::new(rel_str).components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_string_lossy();
                if s.starts_with('.') {
                    return StatusCode::NOT_FOUND.into_response();
                }
                clean_rel.push(seg);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return StatusCode::NOT_FOUND.into_response();
            }
        }
    }

    let is_root_or_index =
        clean_rel.as_os_str().is_empty() || clean_rel.as_os_str() == "index.html";

    if !is_root_or_index {
        let candidate = root.join(&clean_rel);
        if let Ok(canon) = std::fs::canonicalize(&candidate) {
            if canon.starts_with(root) && canon.is_file() && !has_hidden_component(root, &canon) {
                if let Ok(bytes) = tokio::fs::read(&canon).await {
                    let etag = static_etag(&bytes);
                    if if_none_match(req.headers(), &etag) {
                        return not_modified(&etag);
                    }
                    let mut resp = Response::new(Body::from(bytes));
                    let h = resp.headers_mut();
                    h.insert(
                        header::CONTENT_TYPE,
                        HeaderValue::from_static(content_type_for(&canon)),
                    );
                    if let Ok(v) = HeaderValue::from_str(&etag) {
                        h.insert(header::ETAG, v);
                    }
                    h.insert(
                        header::X_CONTENT_TYPE_OPTIONS,
                        HeaderValue::from_static("nosniff"),
                    );
                    // App-shell assets must be revalidated on every load so iOS Safari
                    // never keeps serving a stale CSS/JS build from its disk cache.
                    let ext = canon
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|e| e.to_ascii_lowercase());
                    if matches!(
                        ext.as_deref(),
                        Some("html" | "htm" | "css" | "js" | "mjs" | "webmanifest")
                    ) {
                        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
                    }
                    return resp;
                }
            }
        }
        if clean_rel.extension().is_some() {
            return StatusCode::NOT_FOUND.into_response();
        }
    }

    let index_path = root.join("index.html");
    let Ok(canon_idx) = std::fs::canonicalize(&index_path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !canon_idx.starts_with(root) {
        return StatusCode::NOT_FOUND.into_response();
    }
    match tokio::fs::read(&canon_idx).await {
        Ok(bytes) => {
            let etag = static_etag(&bytes);
            if if_none_match(req.headers(), &etag) {
                return not_modified(&etag);
            }
            let mut resp = Response::new(Body::from(bytes));
            let h = resp.headers_mut();
            h.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/html; charset=utf-8"),
            );
            if let Ok(v) = HeaderValue::from_str(&etag) {
                h.insert(header::ETAG, v);
            }
            h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            h.insert(
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            );
            resp
        }
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}


impl AppState {
    /// Attach webhook / seed-push configuration (builder style; keeps AppState::new signature).
    pub fn with_sync_config(self: Arc<Self>, cfg: SyncConfig) -> Arc<Self> {
        let mut st = Arc::try_unwrap(self).unwrap_or_else(|_| panic!("AppState already shared"));
        st.sync_cfg = cfg;
        Arc::new(st)
    }
}
