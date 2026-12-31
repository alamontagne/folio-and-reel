use crate::archive::{ArchiveQueue, EnqueueError};
use crate::models::{
    ListQuery, ProgressPatch, ProgressResponse, VERSION, fmt_time, plex_filename,
};
use crate::store::{Store, StoreError};
use crate::sync::Syncer;
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use chrono::Utc;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use tokio::sync::Mutex as AsyncMutex;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;

const MAX_BODY_BYTES: usize = 64 * 1024;
/// Pushed seed files may be large (full folder snapshots with expansions).
const MAX_SEED_BYTES: usize = 16 * 1024 * 1024;
/// Double-taps on Sync within this window do not fire a second webhook.
const WEBHOOK_COOLDOWN: Duration = Duration::from_secs(20);
const WEBHOOK_TIMEOUT: Duration = Duration::from_secs(15);
const REEL_FOLDER_ID: &str = "1000000000000000002";
const MAX_QUERY_LEN: usize = 256;

pub struct AppState {
    pub store: Arc<Store>,
    pub syncer: Arc<Syncer>,
    pub queue: Arc<ArchiveQueue>,
    pub static_root: Option<PathBuf>,
    pub api_token_hash: Option<[u8; 32]>,
    pub trusted_origins: HashSet<String>,
    pub allowed_hosts: HashSet<String>,
    /// On-demand webhook sync (Sync button -> Grok Bot routine). Empty URL = local sync.
    pub webhook_url: Option<String>,
    pub webhook_secret: Option<String>,
    /// Bearer token accepted by POST /api/sync/seed.
    pub push_token: Option<String>,
    /// Persistent seed path the fixture provider reads (under /data in the container).
    pub seed_path: Option<PathBuf>,
    webhook_client: reqwest::Client,
    last_webhook_trigger: AsyncMutex<Option<Instant>>,
    seed_write_mu: AsyncMutex<()>,
}

/// Runtime configuration for webhook sync and seed pushes.
#[derive(Default, Clone)]
pub struct SyncConfig {
    pub webhook_url: Option<String>,
    pub webhook_secret: Option<String>,
    pub push_token: Option<String>,
    pub seed_path: Option<PathBuf>,
}

/// Stripe-style HMAC-SHA256 (RFC 2104) over `msg` with `key`.
pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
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

/// `t=<unix>,v1=<lowercase hex hmac>` signature header value.
pub fn webhook_signature(secret: &str, t: i64, body: &[u8]) -> String {
    let mut signed = t.to_string().into_bytes();
    signed.push(b'.');
    signed.extend_from_slice(body);
    format!("t={t},v1={}", hex::encode(hmac_sha256(secret.as_bytes(), &signed)))
}

fn bearer_matches(headers: &HeaderMap, want: &str) -> bool {
    let Some(raw) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let Some((scheme, tok)) = raw.split_once(' ') else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("bearer") {
        return false;
    }
    let got: [u8; 32] = Sha256::digest(tok.trim().as_bytes()).into();
    let want: [u8; 32] = Sha256::digest(want.as_bytes()).into();
    bool::from(got.ct_eq(&want))
}

impl AppState {
    pub fn new(
        store: Arc<Store>,
        syncer: Arc<Syncer>,
        queue: Arc<ArchiveQueue>,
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
        let webhook_client = reqwest::Client::builder()
            .timeout(WEBHOOK_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| format!("build webhook http client: {e}"))?;
        Ok(Arc::new(Self {
            store,
            syncer,
            queue,
            static_root,
            api_token_hash,
            trusted_origins: trusted_set,
            allowed_hosts: allowed_set,
            webhook_url: None,
            webhook_secret: None,
            push_token: None,
            seed_path: None,
            webhook_client,
            last_webhook_trigger: AsyncMutex::new(None),
            seed_write_mu: AsyncMutex::new(()),
        }))
    }

    /// Same as `new`, plus webhook/seed-push configuration.
    pub fn new_with_sync(
        store: Arc<Store>,
        syncer: Arc<Syncer>,
        queue: Arc<ArchiveQueue>,
        static_dir: Option<PathBuf>,
        api_token: Option<String>,
        trusted_origins: Vec<String>,
        allowed_hosts: Vec<String>,
        cfg: SyncConfig,
    ) -> Result<Arc<Self>, String> {
        let base = Self::new(
            store,
            syncer,
            queue,
            static_dir,
            api_token,
            trusted_origins,
            allowed_hosts,
        )?;
        let mut st = Arc::try_unwrap(base).map_err(|_| "state already shared".to_string())?;
        let clean = |v: Option<String>| v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        st.webhook_url = clean(cfg.webhook_url);
        st.webhook_secret = clean(cfg.webhook_secret);
        st.push_token = clean(cfg.push_token);
        st.seed_path = cfg.seed_path;
        Ok(Arc::new(st))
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
            if let Some(v) = part.strip_prefix("reel_session=") {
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
        if let Some(raw) = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
        {
            if let Some((scheme, tok)) = raw.split_once(' ') {
                if scheme.eq_ignore_ascii_case("bearer")
                    && Self::token_matches_hash(&want, tok.trim())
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

fn apply_security_headers(resp: &mut Response) {
    let h = resp.headers_mut();
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    // video.twimg.com returns 403 when a Referer is sent; keep no-referrer on every response.
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; font-src 'self'; img-src 'self' data: blob:; media-src 'self' https://video.twimg.com blob:; connect-src 'self'; frame-ancestors 'none'; base-uri 'self'; form-action 'self'",
        ),
    );
}

fn compressible(resp: &Response) -> bool {
    if resp.status() == StatusCode::PARTIAL_CONTENT || resp.headers().contains_key(header::CONTENT_RANGE)
    {
        return false;
    }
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
        || ct.contains("javascript")
        || ct.contains("webmanifest")
}

async fn finish_response(mut resp: Response, req_headers: &HeaderMap, trusted: &HashSet<String>) -> Response {
    apply_cors(&mut resp, req_headers, trusted);
    apply_security_headers(&mut resp);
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
    .unwrap_or_else(|_| br#"{"error":{"code":"internal","message":"encode error"}}"#.to_vec());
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

const BODY_READ_TIMEOUT: Duration = Duration::from_secs(10);
const SEED_BODY_READ_TIMEOUT: Duration = Duration::from_secs(60);

async fn read_limited_body(body: Body) -> Result<Bytes, Response> {
    match tokio::time::timeout(BODY_READ_TIMEOUT, axum::body::to_bytes(body, MAX_BODY_BYTES)).await {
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

fn parse_query(raw: Option<&str>) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Some(q) = raw else { return map };
    for (k, v) in url::form_urlencoded::parse(q.as_bytes()) {
        map.entry(k.into_owned()).or_insert_with(|| v.into_owned());
    }
    map
}

fn int_param(
    q: &HashMap<String, String>,
    name: &str,
    def: usize,
    min: usize,
    max: usize,
) -> Result<usize, Response> {
    let Some(raw) = q.get(name) else {
        return Ok(def);
    };
    if raw.is_empty() {
        return Ok(def);
    }
    match raw.parse::<usize>() {
        Ok(n) if n >= min && n <= max => Ok(n),
        _ => Err(err_resp(
            StatusCode::BAD_REQUEST,
            "bad_request",
            &format!("{name} must be an integer between {min} and {max}"),
        )),
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 32 && id.bytes().all(|b| b.is_ascii_digit())
}

fn media_cache_dir() -> PathBuf {
    std::env::var("MEDIA_CACHE_DIR")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("./data/media-cache"))
}

async fn handle_session(state: &Arc<AppState>, headers: &HeaderMap, body: Body) -> Response {
    let Some(want) = state.api_token_hash else {
        return json_val_resp(StatusCode::OK, &serde_json::json!({"ok": true, "auth": "open"}));
    };
    let mut token = String::new();
    if let Some(raw) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) {
        if let Some((scheme, tok)) = raw.split_once(' ') {
            if scheme.eq_ignore_ascii_case("bearer") {
                token = tok.trim().to_string();
            }
        }
    }
    if token.is_empty() {
        if let Ok(bytes) = read_limited_body(body).await {
            if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                token = v.get("token").and_then(|t| t.as_str()).unwrap_or("").to_string();
            }
        }
    }
    if token.is_empty() || !AppState::token_matches_hash(&want, token.trim()) {
        return err_resp(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "missing or invalid bearer token",
        );
    }
    let mut resp = json_val_resp(StatusCode::OK, &serde_json::json!({"ok": true}));
    let cookie = format!("reel_session={}; Path=/; HttpOnly; SameSite=Lax", token.trim());
    if let Ok(v) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().insert(header::SET_COOKIE, v);
    }
    resp
}

async fn handle_media(query: Option<&str>) -> Response {
    let q = parse_query(query);
    let url = q.get("url").cloned().or_else(|| q.get("u").cloned()).unwrap_or_default();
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
            return bytes_media_resp(&ctype, bytes);
        }
    }
    match crate::ssrf::fetch_public(&url, crate::ssrf::MAX_IMAGE_BYTES).await {
        Ok(fetched) => {
            let _ = tokio::fs::write(&bin, &fetched.bytes).await;
            let _ = tokio::fs::write(&meta, fetched.content_type.as_bytes()).await;
            bytes_media_resp(&fetched.content_type, fetched.bytes)
        }
        Err(e) => err_resp(StatusCode::BAD_GATEWAY, "fetch_failed", &e),
    }
}

fn bytes_media_resp(ctype: &str, bytes: Vec<u8>) -> Response {
    let mut resp = Response::new(Body::from(bytes));
    *resp.status_mut() = StatusCode::OK;
    if let Ok(v) = HeaderValue::from_str(ctype) {
        resp.headers_mut().insert(header::CONTENT_TYPE, v);
    }
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=86400"),
    );
    resp
}

async fn dispatch(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let path = req.uri().path().to_string();
    let method = req.method().clone();
    let headers = req.headers().clone();
    let trusted = state.trusted_origins.clone();

    if is_api_path(&path) {
        if method == Method::OPTIONS {
            let mut resp = Response::new(Body::empty());
            *resp.status_mut() = StatusCode::NO_CONTENT;
            return finish_response(resp, &headers, &trusted).await;
        }
        // Seed push uses SYNC_PUSH_TOKEN only, matching Folio, so operators do not
        // have to reuse API_TOKEN for the edge helper.
        if path != "/api/health" && path != "/api/sync/seed" && path != "/api/session" {
            if !state.host_allowed(req.headers()) {
                let resp = err_resp(StatusCode::FORBIDDEN, "forbidden", "untrusted host header");
                return finish_response(resp, &headers, &trusted).await;
            }
            if !state.authorized(req.headers()) {
                let mut resp = err_resp(
                    StatusCode::UNAUTHORIZED,
                    "unauthorized",
                    "missing or invalid bearer token",
                );
                resp.headers_mut()
                    .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
                return finish_response(resp, &headers, &trusted).await;
            }
        }
        if !state.check_cross_origin_write(&method, req.headers()) {
            let resp = err_resp(
                StatusCode::FORBIDDEN,
                "forbidden",
                "cross-origin write rejected",
            );
            return finish_response(resp, &headers, &trusted).await;
        }

        let resp = dispatch_api(&state, &path, req).await;
        return finish_response(resp, &headers, &trusted).await;
    }

    let resp = serve_static(&state, &path, &method, req.headers()).await;
    finish_response(resp, &headers, &trusted).await
}

async fn dispatch_api(state: &Arc<AppState>, path: &str, req: Request) -> Response {
    let method = req.method().clone();
    match path {
        "/api/health" => {
            if method != Method::GET {
                return method_not_allowed("GET");
            }
            #[derive(serde::Serialize)]
            struct Health<'a> {
                status: &'a str,
                service: &'a str,
                version: &'a str,
                #[serde(rename = "impl")]
                impl_name: &'a str,
                provider: &'a str,
                archiver: &'a str,
                videos: usize,
                time: String,
                /// Last completed local sync (advances when a pushed seed is applied).
                last_synced_at: Option<String>,
                sync_mode: &'a str,
            }
            json_val_resp(
                StatusCode::OK,
                &Health {
                    status: "ok",
                    service: "x-to-watch",
                    version: VERSION,
                    impl_name: "rust",
                    provider: state.syncer.provider.name(),
                    archiver: state.queue.archiver_name(),
                    videos: state.store.count(),
                    time: fmt_time(Utc::now()),
                    last_synced_at: state.store.last_sync_at(),
                    sync_mode: if state.webhook_url.is_some() { "webhook" } else { "local" },
                },
            )
        }
        "/api/sync/seed" => {
            if method != Method::POST {
                return method_not_allowed("POST");
            }
            handle_seed_push(state, req).await
        }
        "/api/sync" => {
            if method != Method::POST {
                return method_not_allowed("POST");
            }
            let query = parse_query(req.uri().query());
            let force_local = query.get("local").map(|v| v == "1").unwrap_or(false);
            if !force_local && state.webhook_url.is_some() {
                return handle_webhook_sync(state).await;
            }
            let bytes = match read_limited_body(req.into_body()).await {
                Ok(b) => b,
                Err(r) => return r,
            };
            #[derive(Default, Deserialize)]
            struct SyncBody {
                #[serde(default)]
                full: bool,
            }
            let body: SyncBody = if bytes.iter().all(|b| b.is_ascii_whitespace()) {
                SyncBody::default()
            } else {
                match serde_json::from_slice(&bytes) {
                    Ok(v) => v,
                    Err(_) => {
                        return err_resp(StatusCode::BAD_REQUEST, "bad_request", "body must be JSON");
                    }
                }
            };
            match state.syncer.shared(body.full).await {
                Ok(res) => json_val_resp(StatusCode::OK, &res),
                Err(e) => err_resp(StatusCode::BAD_GATEWAY, "sync_failed", &e),
            }
        }
        "/api/session" => {
            if method != Method::POST {
                return method_not_allowed("POST");
            }
            let headers = req.headers().clone();
            handle_session(state, &headers, req.into_body()).await
        }
        "/api/media" => {
            if method != Method::GET && method != Method::HEAD {
                return method_not_allowed("GET");
            }
            handle_media(req.uri().query()).await
        }
        "/api/videos" => {
            if method != Method::GET {
                return method_not_allowed("GET");
            }
            handle_list_videos(state, req.uri().query())
        }
        "/api/history" => {
            if method != Method::GET {
                return method_not_allowed("GET");
            }
            handle_history(state, req.uri().query())
        }
        "/api/stats" => {
            if method != Method::GET {
                return method_not_allowed("GET");
            }
            let st = state.store.stats();
            json_val_resp(StatusCode::OK, &st)
        }
        _ if path.starts_with("/api/videos/") => {
            let rest = path.trim_start_matches("/api/videos/").trim_matches('/');
            let parts: Vec<&str> = rest.split('/').collect();
            if parts.is_empty() || !valid_id(parts[0]) || parts.len() > 3 {
                return err_resp(StatusCode::NOT_FOUND, "not_found", "no such video");
            }
            let id = parts[0];
            let action = parts.get(1).copied().unwrap_or("");
            let sub = parts.get(2).copied().unwrap_or("");
            handle_video_action(state, id, action, sub, req).await
        }
        _ => err_resp(StatusCode::NOT_FOUND, "not_found", "no such endpoint"),
    }
}

async fn handle_webhook_sync(state: &Arc<AppState>) -> Response {
    let Some(url) = state.webhook_url.as_deref() else {
        return err_resp(StatusCode::SERVICE_UNAVAILABLE, "webhook_unconfigured", "webhook URL not set");
    };
    let Some(secret) = state.webhook_secret.as_deref() else {
        return err_resp(
            StatusCode::SERVICE_UNAVAILABLE,
            "webhook_unconfigured",
            "SYNC_WEBHOOK_SECRET is not set",
        );
    };

    {
        let mut last = state.last_webhook_trigger.lock().await;
        if let Some(t) = *last {
            let elapsed = t.elapsed();
            if elapsed < WEBHOOK_COOLDOWN {
                let retry = (WEBHOOK_COOLDOWN - elapsed).as_secs() + 1;
                return json_val_resp(
                    StatusCode::OK,
                    &serde_json::json!({
                        "mode": "webhook",
                        "triggered": false,
                        "cooldown": true,
                        "retry_after_sec": retry.min(WEBHOOK_COOLDOWN.as_secs()),
                        "last_synced_at": state.store.last_sync_at(),
                    }),
                );
            }
        }
        // Reserve the slot before the network call so concurrent taps cannot both fire.
        *last = Some(Instant::now());
    }

    let previous = state.store.last_sync_at();
    let now = Utc::now().timestamp();
    let body = serde_json::to_vec(&serde_json::json!({
        "source": "reel",
        "folder_id": REEL_FOLDER_ID,
        "triggered_at": now,
    }))
    .unwrap_or_default();
    let sig = webhook_signature(secret, now, &body);

    let result = state
        .webhook_client
        .post(url)
        .header(header::CONTENT_TYPE, "application/json")
        .header("X-Reel-Signature", sig)
        .body(body)
        .send()
        .await;

    let failure = match result {
        Ok(resp) if resp.status().is_success() => None,
        Ok(resp) => Some(format!("webhook returned HTTP {}", resp.status().as_u16())),
        Err(e) => Some(format!(
            "webhook request failed: {}",
            if e.is_timeout() { "timeout" } else if e.is_connect() { "connect error" } else { "request error" }
        )),
    };
    if let Some(msg) = failure {
        // Let the user retry right away after a failed trigger.
        *state.last_webhook_trigger.lock().await = None;
        eprintln!("webhook sync: {msg}");
        return err_resp(StatusCode::BAD_GATEWAY, "webhook_failed", &msg);
    }

    json_val_resp(
        StatusCode::OK,
        &serde_json::json!({
            "mode": "webhook",
            "triggered": true,
            "last_synced_at": previous,
            "cooldown_sec": WEBHOOK_COOLDOWN.as_secs(),
        }),
    )
}

async fn handle_seed_push(state: &Arc<AppState>, req: Request) -> Response {
    let Some(want) = state.push_token.as_deref() else {
        return err_resp(
            StatusCode::SERVICE_UNAVAILABLE,
            "seed_push_disabled",
            "SYNC_PUSH_TOKEN is not set",
        );
    };
    if !bearer_matches(req.headers(), want) {
        return err_resp(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "missing or invalid bearer token",
        );
    }
    let Some(seed_path) = state.seed_path.clone() else {
        return err_resp(
            StatusCode::SERVICE_UNAVAILABLE,
            "seed_push_disabled",
            "no persistent seed path configured",
        );
    };
    let bytes = match tokio::time::timeout(
        SEED_BODY_READ_TIMEOUT,
        axum::body::to_bytes(req.into_body(), MAX_SEED_BYTES),
    )
    .await
    {
        Ok(Ok(b)) => b,
        Ok(Err(_)) => {
            return err_resp(
                StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
                "seed body too large (max 16 MiB) or unreadable",
            );
        }
        Err(_) => {
            return err_resp(
                StatusCode::REQUEST_TIMEOUT,
                "bad_request",
                "request body read timed out",
            );
        }
    };
    if let Err(e) = crate::provider::validate_seed(&bytes) {
        return err_resp(StatusCode::BAD_REQUEST, "bad_request", &e);
    }

    let _guard = state.seed_write_mu.lock().await;
    let write_path = seed_path.clone();
    let payload = bytes.clone();
    let written = tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        use std::io::Write;
        let dir = write_path
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."));
        let name = write_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "seed.json".to_string());
        let tmp = dir.join(format!(".{name}.tmp-{}", std::process::id()));
        {
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(&payload)?;
            f.sync_all()?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        if let Err(e) = std::fs::rename(&tmp, &write_path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        if let Ok(d) = std::fs::File::open(&dir) {
            let _ = d.sync_all();
        }
        Ok(())
    })
    .await;
    match written {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            eprintln!("seed push: write failed: {e}");
            return err_resp(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "could not persist seed",
            );
        }
        Err(_) => {
            return err_resp(StatusCode::INTERNAL_SERVER_ERROR, "internal", "seed write task failed");
        }
    }

    // Full local sync so metadata refreshes for known videos too; watch/progress/queue state is preserved.
    match state.syncer.shared(true).await {
        Ok(res) => {
            let mut v = serde_json::to_value(&res).unwrap_or_else(|_| serde_json::json!({}));
            if let Some(obj) = v.as_object_mut() {
                obj.insert("seed_bytes".into(), serde_json::json!(bytes.len()));
                obj.insert("last_synced_at".into(), serde_json::json!(state.store.last_sync_at()));
            }
            json_val_resp(StatusCode::OK, &v)
        }
        Err(e) => err_resp(StatusCode::BAD_GATEWAY, "sync_failed", &e),
    }
}

fn handle_list_videos(state: &Arc<AppState>, query: Option<&str>) -> Response {
    let q = parse_query(query);
    let status = q
        .get("status")
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| "all".to_string());
    let plex_status = q
        .get("plex_status")
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| "all".to_string());
    let sort = q
        .get("sort")
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| "published_at".to_string());
    let order = q
        .get("order")
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| "desc".to_string());
    let search_q = q.get("q").cloned().unwrap_or_default();

    if !matches!(
        status.as_str(),
        "unread" | "in_progress" | "watched" | "all" | "open"
    ) {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "status must be one of unread, in_progress, watched, all, open",
        );
    }
    if !matches!(
        plex_status.as_str(),
        "none" | "queued" | "downloading" | "saved" | "failed" | "all"
    ) {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "plex_status must be one of none, queued, downloading, saved, failed, all",
        );
    }
    if !matches!(
        sort.as_str(),
        "published_at" | "bookmarked_at" | "title" | "duration_sec" | "progress" | "last_played_at"
    ) {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "sort must be one of published_at, bookmarked_at, title, duration_sec, progress, last_played_at",
        );
    }
    if !matches!(order.as_str(), "asc" | "desc") {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "order must be one of asc, desc",
        );
    }
    if search_q.len() > MAX_QUERY_LEN {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "q must be at most 256 bytes",
        );
    }

    let limit = match int_param(&q, "limit", 100, 1, 500) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let offset = match int_param(&q, "offset", 0, 0, 1 << 30) {
        Ok(v) => v,
        Err(r) => return r,
    };

    let lq = ListQuery {
        status: status.clone(),
        plex_status: plex_status.clone(),
        sort: sort.clone(),
        order: order.clone(),
        limit,
        offset,
        q: search_q,
    };
    let (items, total) = state.store.list(&lq);
    let (counts, plex_counts) = state.store.counts();

    #[derive(serde::Serialize)]
    struct ListResp {
        items: Vec<crate::models::Video>,
        total: usize,
        limit: usize,
        offset: usize,
        sort: String,
        order: String,
        status: String,
        plex_status: String,
        counts: HashMap<String, usize>,
        plex_counts: HashMap<String, usize>,
    }

    json_val_resp(
        StatusCode::OK,
        &ListResp {
            items,
            total,
            limit,
            offset,
            sort,
            order,
            status,
            plex_status,
            counts,
            plex_counts,
        },
    )
}

fn handle_history(state: &Arc<AppState>, query: Option<&str>) -> Response {
    let q = parse_query(query);
    let limit = match int_param(&q, "limit", 50, 1, 500) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let offset = match int_param(&q, "offset", 0, 0, 1 << 30) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let reason = q.get("reason").cloned().unwrap_or_default();
    if !reason.is_empty() && reason != "finished" && reason != "marked_watched" {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "reason must be one of finished, marked_watched",
        );
    }
    let (items, total) = state.store.history(limit, offset, &reason);
    let by_month = state.store.by_month();

    #[derive(serde::Serialize)]
    struct HistResp {
        items: Vec<crate::models::Video>,
        total: usize,
        limit: usize,
        offset: usize,
        by_month: Vec<crate::models::MonthBucket>,
    }
    json_val_resp(
        StatusCode::OK,
        &HistResp {
            items,
            total,
            limit,
            offset,
            by_month,
        },
    )
}

async fn handle_video_action(
    state: &Arc<AppState>,
    id: &str,
    action: &str,
    sub: &str,
    req: Request,
) -> Response {
    let method = req.method().clone();
    match (action, sub) {
        ("", "") => {
            if method != Method::GET {
                return method_not_allowed("GET");
            }
            match state.store.detail(id) {
                Some(d) => json_val_resp(StatusCode::OK, &d),
                None => err_resp(StatusCode::NOT_FOUND, "not_found", "no such video"),
            }
        }
        ("progress", "") => {
            if method != Method::PATCH && method != Method::POST {
                return method_not_allowed("PATCH, POST");
            }
            let bytes = match read_limited_body(req.into_body()).await {
                Ok(b) => b,
                Err(r) => return r,
            };
            let patch: ProgressPatch = if bytes.iter().all(|b| b.is_ascii_whitespace()) {
                ProgressPatch::default()
            } else {
                match serde_json::from_slice(&bytes) {
                    Ok(v) => v,
                    Err(_) => {
                        return err_resp(StatusCode::BAD_REQUEST, "bad_request", "body must be JSON");
                    }
                }
            };
            match state.store.save_progress(id, &patch, Utc::now()) {
                Ok((video, auto_completed)) => json_val_resp(
                    StatusCode::OK,
                    &ProgressResponse {
                        video,
                        auto_completed,
                    },
                ),
                Err(StoreError::BadRequest(msg)) => {
                    err_resp(StatusCode::BAD_REQUEST, "bad_request", &msg)
                }
                Err(StoreError::NotFound) => {
                    err_resp(StatusCode::NOT_FOUND, "not_found", "no such video")
                }
                Err(StoreError::Internal(msg)) => {
                    err_resp(StatusCode::INTERNAL_SERVER_ERROR, "internal", &msg)
                }
            }
        }
        ("watched" | "done", "") => {
            if method != Method::POST {
                return method_not_allowed("POST");
            }
            let bytes = match read_limited_body(req.into_body()).await {
                Ok(b) => b,
                Err(r) => return r,
            };
            #[derive(Default, Deserialize)]
            struct WatchedBody {
                #[serde(default)]
                reason: String,
            }
            let body: WatchedBody = if bytes.iter().all(|b| b.is_ascii_whitespace()) {
                WatchedBody::default()
            } else {
                match serde_json::from_slice(&bytes) {
                    Ok(v) => v,
                    Err(_) => {
                        return err_resp(StatusCode::BAD_REQUEST, "bad_request", "body must be JSON");
                    }
                }
            };
            match state.store.mark_watched(id, &body.reason, Utc::now()) {
                Ok(v) => json_val_resp(StatusCode::OK, &v),
                Err(StoreError::BadRequest(msg)) => {
                    err_resp(StatusCode::BAD_REQUEST, "bad_request", &msg)
                }
                Err(StoreError::NotFound) => {
                    err_resp(StatusCode::NOT_FOUND, "not_found", "no such video")
                }
                Err(StoreError::Internal(msg)) => {
                    err_resp(StatusCode::INTERNAL_SERVER_ERROR, "internal", &msg)
                }
            }
        }
        ("reopen", "") => {
            if method != Method::POST {
                return method_not_allowed("POST");
            }
            match state.store.reopen(id, Utc::now()) {
                Ok(v) => json_val_resp(StatusCode::OK, &v),
                Err(StoreError::NotFound) => {
                    err_resp(StatusCode::NOT_FOUND, "not_found", "no such video")
                }
                Err(StoreError::BadRequest(msg)) => {
                    err_resp(StatusCode::BAD_REQUEST, "bad_request", &msg)
                }
                Err(StoreError::Internal(msg)) => {
                    err_resp(StatusCode::INTERNAL_SERVER_ERROR, "internal", &msg)
                }
            }
        }
        ("archive-plex", "") => {
            if method != Method::POST {
                return method_not_allowed("POST");
            }
            match state.queue.enqueue(id).await {
                Ok((v, newly_queued)) => {
                    let st = if newly_queued {
                        StatusCode::ACCEPTED
                    } else {
                        StatusCode::OK
                    };
                    json_val_resp(st, &v)
                }
                Err(EnqueueError::Disabled) => err_resp(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "archive_unavailable",
                    "archiving is disabled (PLEX_ARCHIVE_DIR unset or PLEX_ARCHIVER=off)",
                ),
                Err(EnqueueError::NotFound) => {
                    err_resp(StatusCode::NOT_FOUND, "not_found", "no such video")
                }
                Err(EnqueueError::Internal(msg)) => {
                    err_resp(StatusCode::INTERNAL_SERVER_ERROR, "internal", &msg)
                }
            }
        }
        ("plex", "") => {
            if method != Method::GET {
                return method_not_allowed("GET");
            }
            let Some(v) = state.store.get(id) else {
                return err_resp(StatusCode::NOT_FOUND, "not_found", "no such video");
            };
            #[derive(serde::Serialize)]
            struct PlexState {
                id: String,
                plex_status: String,
                plex_path: Option<String>,
                plex_error: Option<String>,
                plex_saved_at: Option<String>,
                plex_bytes: Option<i64>,
                plex_filename: String,
            }
            let fname = plex_filename(&v.published_at, &v.author_handle, &v.id);
            json_val_resp(
                StatusCode::OK,
                &PlexState {
                    id: v.id,
                    plex_status: v.plex_status,
                    plex_path: v.plex_path,
                    plex_error: v.plex_error,
                    plex_saved_at: v.plex_saved_at,
                    plex_bytes: v.plex_bytes,
                    plex_filename: fname,
                },
            )
        }
        ("plex", "file") => {
            if method != Method::GET && method != Method::HEAD {
                return method_not_allowed("GET, HEAD");
            }
            let Some(v) = state.store.get(id) else {
                return err_resp(StatusCode::NOT_FOUND, "not_found", "no such video");
            };
            if v.plex_status != "saved" {
                return err_resp(
                    StatusCode::NOT_FOUND,
                    "not_found",
                    "archived video file not available",
                );
            }
            let Some(archive_root) = state.queue.canonical_dir() else {
                return err_resp(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "archive_unavailable",
                    "archiving is disabled",
                );
            };
            let Some(ref raw_path) = v.plex_path else {
                return err_resp(StatusCode::NOT_FOUND, "not_found", "archived path missing");
            };
            let Ok(canon) = std::fs::canonicalize(raw_path) else {
                return err_resp(StatusCode::NOT_FOUND, "not_found", "archived file missing");
            };
            if !canon.starts_with(archive_root) || !canon.is_file() {
                return err_resp(StatusCode::NOT_FOUND, "not_found", "archived file outside root");
            }
            serve_file_with_range(&canon, &method, req.headers()).await
        }
        _ => err_resp(StatusCode::NOT_FOUND, "not_found", "no such endpoint"),
    }
}

// ---------- Safe static file serving with HTTP Range support ----------

fn mime_for(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("html") | Some("htm") => "text/html; charset=utf-8",
        Some("js") | Some("mjs") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("webmanifest") => "application/manifest+json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("mp4") => "video/mp4",
        Some("m3u8") => "application/vnd.apple.mpegurl",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    }
}

enum ByteRange {
    Full,
    Partial(u64, u64),
    Unsatisfiable,
}

/// RFC 9110 section 14.2: units we do not understand must be ignored, and malformed or
/// multi-range headers may be. Only a well-formed single range that misses the file is a 416.
fn parse_byte_range(header_val: &str, total: u64) -> ByteRange {
    let Some((unit, spec)) = header_val.split_once('=') else {
        return ByteRange::Full;
    };
    if !unit.trim().eq_ignore_ascii_case("bytes") || total == 0 {
        return ByteRange::Full;
    }
    let Some((first, last)) = spec.trim().split_once('-') else {
        return ByteRange::Full;
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    // Positions past u64::MAX are still valid syntax, so saturate instead of failing.
    let num = |s: &str| s.parse::<u64>().unwrap_or(u64::MAX);
    if first.is_empty() && digits(last) {
        return match num(last) {
            0 => ByteRange::Unsatisfiable,
            n => ByteRange::Partial(total.saturating_sub(n), total - 1),
        };
    }
    if !digits(first) || !(last.is_empty() || digits(last)) {
        return ByteRange::Full; // malformed, or "0-1,5-6"
    }
    let start = num(first);
    let end = if last.is_empty() { u64::MAX } else { num(last) };
    if end < start {
        ByteRange::Full
    } else if start >= total {
        ByteRange::Unsatisfiable
    } else {
        ByteRange::Partial(start, end.min(total - 1))
    }
}

async fn serve_file_with_range(path: &Path, method: &Method, headers: &HeaderMap) -> Response {
    // Open first, then stat the handle: length, validator and bytes describe the same file
    // even if the path is replaced while we are serving it.
    let not_found = || err_resp(StatusCode::NOT_FOUND, "not_found", "file not found");
    let Ok(mut file) = tokio::fs::File::open(path).await else {
        return not_found();
    };
    let meta = match file.metadata().await {
        Ok(m) if m.is_file() => m,
        _ => return not_found(),
    };
    let total = meta.len();
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    let etag = format!("\"{total:x}-{mtime:x}\"");

    // Range is only defined for GET, and a failed If-Range means "send the whole file".
    let if_range_ok = headers
        .get(header::IF_RANGE)
        .is_none_or(|v| v.as_bytes() == etag.as_bytes());
    if headers.get(header::RANGE).is_none()
        && headers
            .get(header::IF_NONE_MATCH)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.split(',').any(|p| p.trim() == etag || p.trim() == "*"))
    {
        let mut resp = Response::new(Body::empty());
        *resp.status_mut() = StatusCode::NOT_MODIFIED;
        if let Ok(v) = HeaderValue::from_str(&etag) {
            resp.headers_mut().insert(header::ETAG, v);
        }
        return resp;
    }
    let range = match headers.get(header::RANGE).and_then(|v| v.to_str().ok()) {
        Some(r) if *method == Method::GET && if_range_ok => parse_byte_range(r, total),
        _ => ByteRange::Full,
    };
    let (status, start, len, content_range) = match range {
        ByteRange::Full => (StatusCode::OK, 0, total, None),
        ByteRange::Partial(s, e) => (
            StatusCode::PARTIAL_CONTENT,
            s,
            e - s + 1,
            Some(format!("bytes {s}-{e}/{total}")),
        ),
        ByteRange::Unsatisfiable => {
            let mut resp = err_resp(
                StatusCode::RANGE_NOT_SATISFIABLE,
                "range_not_satisfiable",
                "requested range is outside the file",
            );
            if let Ok(v) = HeaderValue::from_str(&format!("bytes */{total}")) {
                resp.headers_mut().insert(header::CONTENT_RANGE, v);
            }
            return resp;
        }
    };

    let body = if *method == Method::HEAD || len == 0 {
        Body::empty()
    } else {
        if start > 0 && file.seek(std::io::SeekFrom::Start(start)).await.is_err() {
            return err_resp(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "could not seek file",
            );
        }
        // 64 KiB at a time: memory per connection no longer depends on the file size.
        Body::from_stream(ReaderStream::with_capacity(file.take(len), 64 * 1024))
    };

    let mut resp = Response::new(body);
    *resp.status_mut() = status;
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime_for(path)));
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    // App-shell assets must be revalidated on every load so iOS Safari
    // never keeps serving a stale CSS/JS build from its disk cache.
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase());
    if matches!(
        ext.as_deref(),
        Some("html" | "htm" | "css" | "js" | "mjs" | "webmanifest")
    ) {
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    }
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    for (name, value) in [(header::ETAG, Some(etag)), (header::CONTENT_RANGE, content_range)] {
        if let Some(v) = value.and_then(|v| HeaderValue::from_str(&v).ok()) {
            h.insert(name, v);
        }
    }
    resp
}

async fn serve_static(
    state: &Arc<AppState>,
    raw_path: &str,
    method: &Method,
    headers: &HeaderMap,
) -> Response {
    let Some(ref root) = state.static_root else {
        return err_resp(StatusCode::NOT_FOUND, "not_found", "no frontend configured");
    };
    if *method != Method::GET && *method != Method::HEAD {
        return method_not_allowed("GET, HEAD");
    }
    if raw_path.contains('\0') {
        return err_resp(StatusCode::BAD_REQUEST, "bad_request", "invalid path");
    }

    let rel = raw_path.trim_start_matches('/');
    let mut candidate = root.clone();
    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(seg) => {
                if seg.to_string_lossy().starts_with('.') {
                    return err_resp(StatusCode::NOT_FOUND, "not_found", "not found");
                }
                candidate.push(seg);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return err_resp(StatusCode::NOT_FOUND, "not_found", "not found");
            }
        }
    }

    let resolved = if let Ok(canon) = std::fs::canonicalize(&candidate) {
        if canon.starts_with(root) && canon.is_file() {
            Some(canon)
        } else if canon.starts_with(root) && canon.is_dir() {
            let idx = canon.join("index.html");
            std::fs::canonicalize(&idx)
                .ok()
                .filter(|c| c.starts_with(root) && c.is_file())
        } else {
            None
        }
    } else {
        None
    };

    let target = match resolved {
        Some(p) => p,
        None => {
            let fallback = root.join("index.html");
            match std::fs::canonicalize(&fallback) {
                Ok(c) if c.starts_with(root) && c.is_file() => c,
                _ => return err_resp(StatusCode::NOT_FOUND, "not_found", "not found"),
            }
        }
    };

    serve_file_with_range(&target, method, headers).await
}
