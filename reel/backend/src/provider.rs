use crate::models::{
    FolderSnapshot, QuotedPost, Skipped, SourceItem, Unavailable, Variant, fmt_time, round3,
};
use chrono::{DateTime, Duration, Utc};
use regex::Regex;
use reqwest::header::HeaderMap;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use tokio::sync::Mutex;
use url::Url;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub trait Provider: Send + Sync {
    fn name(&self) -> &'static str;
    fn fetch<'a>(
        &'a self,
        known: &'a HashMap<String, String>,
        full: bool,
    ) -> BoxFuture<'a, Result<FolderSnapshot, String>>;

    /// Resolves once no credential exchange is in flight. Awaited before the process exits.
    fn quiesce<'a>(&'a self) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }
}

// ---------- raw X API v2 shapes ----------

#[derive(Debug, Clone, Deserialize)]
pub struct XVariant {
    pub bit_rate: Option<i64>,
    #[serde(default)]
    pub content_type: String,
    #[serde(default)]
    pub url: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct XMedia {
    #[serde(default)]
    pub media_key: String,
    #[serde(rename = "type", default)]
    pub media_type: String,
    #[serde(default)]
    pub preview_image_url: String,
    #[serde(default)]
    pub width: i32,
    #[serde(default)]
    pub height: i32,
    pub duration_ms: Option<i64>,
    #[serde(default)]
    pub variants: Vec<XVariant>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct XRef {
    #[serde(rename = "type", default)]
    pub ref_type: String,
    #[serde(default)]
    pub id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct XAttachments {
    #[serde(default)]
    pub media_keys: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct XNote {
    #[serde(default)]
    pub text: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct XPost {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub author_id: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub lang: String,
    pub attachments: Option<XAttachments>,
    pub note_tweet: Option<XNote>,
    pub note_post: Option<XNote>,
    #[serde(default)]
    pub referenced_tweets: Vec<XRef>,
    #[serde(default)]
    pub referenced_posts: Vec<XRef>,
}

impl XPost {
    fn full_text(&self) -> &str {
        if let Some(ref nt) = self.note_tweet {
            if !nt.text.is_empty() {
                return &nt.text;
            }
        }
        if let Some(ref np) = self.note_post {
            if !np.text.is_empty() {
                return &np.text;
            }
        }
        &self.text
    }

    fn refs(&self) -> &[XRef] {
        if !self.referenced_tweets.is_empty() {
            &self.referenced_tweets
        } else {
            &self.referenced_posts
        }
    }

    fn media_keys(&self) -> &[String] {
        self.attachments
            .as_ref()
            .map(|a| a.media_keys.as_slice())
            .unwrap_or(&[])
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct XUser {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub username: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct XIncludes {
    #[serde(default)]
    pub media: Vec<XMedia>,
    #[serde(default)]
    pub users: Vec<XUser>,
    #[serde(default)]
    pub tweets: Vec<XPost>,
    #[serde(default)]
    pub posts: Vec<XPost>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct XApiError {
    #[serde(default)]
    pub resource_id: String,
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub title: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct XPostsResponse {
    #[serde(default)]
    pub data: Vec<XPost>,
    #[serde(default)]
    pub includes: XIncludes,
    #[serde(default)]
    pub errors: Vec<XApiError>,
}

fn tco_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\s*https?://t\.co/[A-Za-z0-9]+").unwrap())
}

fn space_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\s+").unwrap())
}

fn dim_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"/(\d+)x(\d+)/").unwrap())
}

pub fn decode_html_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            if let Some(rel) = s[i..].find(';') {
                let entity = &s[i + 1..i + rel];
                let decoded = match entity {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" | "#39" | "#x27" | "#X27" => Some('\''),
                    "nbsp" => Some(' '),
                    _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                        u32::from_str_radix(&entity[2..], 16)
                            .ok()
                            .and_then(char::from_u32)
                    }
                    _ if entity.starts_with('#') => {
                        entity[1..].parse::<u32>().ok().and_then(char::from_u32)
                    }
                    _ => None,
                };
                if let Some(ch) = decoded {
                    out.push(ch);
                    i += rel + 1;
                    continue;
                }
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

pub fn make_title(text: &str, handle: &str) -> String {
    let decoded = decode_html_entities(text);
    for raw_line in decoded.split('\n') {
        let no_tco = tco_re().replace_all(raw_line, "");
        let line = space_re().replace_all(&no_tco, " ");
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let chars: Vec<char> = line.chars().collect();
        if chars.len() > 140 {
            let prefix: String = chars[..139].iter().collect();
            return format!("{}…", prefix.trim_end());
        }
        return line.to_string();
    }
    if !handle.is_empty() {
        format!("Video by @{handle}")
    } else {
        "Video".to_string()
    }
}

fn variant_dims(v: &XVariant, m: &XMedia) -> (Option<i32>, Option<i32>) {
    if let Some(caps) = dim_re().captures(&v.url) {
        if let (Ok(w), Ok(h)) = (caps[1].parse::<i32>(), caps[2].parse::<i32>()) {
            if w > 0 && h > 0 {
                return (Some(w), Some(h));
            }
        }
    }
    if m.width > 0 && m.height > 0 {
        return (Some(m.width), Some(m.height));
    }
    (None, None)
}

fn pick_video<'a>(keys: &[String], media: &'a HashMap<String, XMedia>) -> Option<&'a XMedia> {
    for k in keys {
        let Some(m) = media.get(k) else { continue };
        if m.media_type != "video" && m.media_type != "animated_gif" {
            continue;
        }
        if m.variants
            .iter()
            .any(|v| v.content_type == "video/mp4" && !v.url.is_empty())
        {
            return Some(m);
        }
    }
    None
}

fn normalize_time(s: &str) -> String {
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return fmt_time(dt.with_timezone(&Utc));
    }
    s.to_string()
}

pub fn normalize(
    ids: &[String],
    resp: &XPostsResponse,
) -> (Vec<SourceItem>, Vec<Skipped>, Vec<Unavailable>) {
    let mut media: HashMap<String, XMedia> = HashMap::with_capacity(resp.includes.media.len());
    for m in &resp.includes.media {
        media.insert(m.media_key.clone(), m.clone());
    }
    let mut users: HashMap<String, XUser> = HashMap::with_capacity(resp.includes.users.len());
    for u in &resp.includes.users {
        users.insert(u.id.clone(), u.clone());
    }
    let mut posts: HashMap<String, XPost> = HashMap::with_capacity(resp.data.len());
    for p in &resp.data {
        posts.insert(p.id.clone(), p.clone());
    }
    let mut refs: HashMap<String, XPost> =
        HashMap::with_capacity(resp.includes.tweets.len() + resp.includes.posts.len());
    for p in &resp.includes.tweets {
        refs.insert(p.id.clone(), p.clone());
    }
    for p in &resp.includes.posts {
        refs.insert(p.id.clone(), p.clone());
    }

    let mut unavailable = Vec::new();
    for e in &resp.errors {
        let id = if !e.resource_id.is_empty() {
            e.resource_id.clone()
        } else {
            e.value.clone()
        };
        let reason = if e.title.is_empty() {
            "unavailable".to_string()
        } else {
            e.title.to_lowercase().replace(' ', "_")
        };
        unavailable.push(Unavailable { id, reason });
    }

    let mut skipped = Vec::new();
    let mut items = Vec::new();
    let mut seen = HashSet::new();

    for id in ids {
        if !seen.insert(id.clone()) {
            continue;
        }
        let Some(p) = posts.get(id) else {
            continue;
        };

        let mut picked = pick_video(p.media_keys(), &media);
        let mut video_source = "post".to_string();
        let mut video_post_id = p.id.clone();

        let mut quoted_ref: Option<&XPost> = None;
        for r in p.refs() {
            if r.ref_type == "quoted" {
                if let Some(rp) = refs.get(&r.id).or_else(|| posts.get(&r.id)) {
                    quoted_ref = Some(rp);
                    break;
                }
            }
        }
        let quoted_post = quoted_ref.map(|qp| {
            let qu = users.get(&qp.author_id);
            QuotedPost {
                id: qp.id.clone(),
                author_handle: qu.map(|u| u.username.clone()).unwrap_or_default(),
                text: decode_html_entities(qp.full_text()),
            }
        });

        if picked.is_none() {
            if let Some(qp) = quoted_ref {
                if let Some(qm) = pick_video(qp.media_keys(), &media) {
                    picked = Some(qm);
                    video_source = "quoted_post".to_string();
                    video_post_id = qp.id.clone();
                }
            }
        }

        let Some(m) = picked else {
            skipped.push(Skipped {
                id: id.clone(),
                reason: "no_video".to_string(),
            });
            continue;
        };

        let user = users.get(&p.author_id);
        let handle = user.map(|u| u.username.clone()).unwrap_or_default();
        let author_name = user.map(|u| u.name.clone()).unwrap_or_default();
        let source_url = if handle.is_empty() {
            format!("https://x.com/i/status/{}", p.id)
        } else {
            format!("https://x.com/{handle}/status/{}", p.id)
        };

        let text = decode_html_entities(p.full_text());
        let title = make_title(&text, &handle);
        let duration_sec = m
            .duration_ms
            .map(|ms| round3(ms as f64 / 1000.0))
            .unwrap_or(0.0);
        let thumbnail_url = if m.preview_image_url.is_empty() {
            None
        } else {
            Some(m.preview_image_url.clone())
        };

        let mut mp4s: Vec<Variant> = Vec::new();
        let mut hls: Vec<Variant> = Vec::new();
        for v in &m.variants {
            if v.url.is_empty() {
                continue;
            }
            match v.content_type.as_str() {
                "video/mp4" => {
                    let (w, h) = variant_dims(v, m);
                    mp4s.push(Variant {
                        bit_rate: v.bit_rate,
                        content_type: v.content_type.clone(),
                        url: v.url.clone(),
                        width: w,
                        height: h,
                    });
                }
                "application/x-mpegURL" => {
                    hls.push(Variant {
                        bit_rate: v.bit_rate,
                        content_type: v.content_type.clone(),
                        url: v.url.clone(),
                        width: None,
                        height: None,
                    });
                }
                _ => {}
            }
        }
        mp4s.sort_by(|a, b| {
            b.bit_rate
                .unwrap_or(-1)
                .cmp(&a.bit_rate.unwrap_or(-1))
        });

        let (video_url, video_bitrate, video_width, video_height) = if let Some(best) = mp4s.first() {
            (
                best.url.clone(),
                best.bit_rate,
                best.width,
                best.height,
            )
        } else {
            (String::new(), None, None, None)
        };
        let hls_url = hls.first().map(|h| h.url.clone());

        let mut variants = mp4s;
        variants.extend(hls);

        items.push(SourceItem {
            id: p.id.clone(),
            title,
            text,
            author_name,
            author_handle: handle,
            published_at: normalize_time(&p.created_at),
            source_url,
            lang: p.lang.clone(),
            duration_sec,
            thumbnail_url,
            video_url,
            hls_url,
            video_width,
            video_height,
            video_bitrate,
            media_key: m.media_key.clone(),
            video_source,
            video_post_id,
            variants,
            quoted_post,
        });
    }

    (items, skipped, unavailable)
}

// ---------- FixtureProvider ----------

pub struct FixtureProvider {
    pub path: PathBuf,
}

#[derive(Deserialize)]
pub struct FixtureFile {
    #[serde(default)]
    folder_id: String,
    #[serde(default)]
    folder_name: String,
    #[serde(default)]
    folder_ids: Vec<String>,
    #[serde(default)]
    unavailable: Vec<Unavailable>,
    #[serde(default)]
    posts: XPostsResponse,
}

impl Provider for FixtureProvider {
    fn name(&self) -> &'static str {
        "fixture"
    }

    fn fetch<'a>(
        &'a self,
        known: &'a HashMap<String, String>,
        full: bool,
    ) -> BoxFuture<'a, Result<FolderSnapshot, String>> {
        Box::pin(async move {
            let bytes = tokio::fs::read(&self.path)
                .await
                .map_err(|e| format!("read fixture {}: {e}", self.path.display()))?;
            let ff: FixtureFile =
                serde_json::from_slice(&bytes).map_err(|e| format!("parse fixture: {e}"))?;
            let (all_items, skipped, mut unavailable) = normalize(&ff.folder_ids, &ff.posts);
            unavailable.extend(ff.unavailable);
            let items: Vec<SourceItem> = all_items
                .into_iter()
                .filter(|it| full || !known.contains_key(&it.id))
                .collect();
            Ok(FolderSnapshot {
                folder_id: ff.folder_id,
                folder_name: ff.folder_name,
                ids: ff.folder_ids,
                items,
                skipped,
                unavailable,
                complete: true,
            })
        })
    }
}

// ---------- XApiProvider (OAuth 2.0 refresh + 429/5xx retry + quoted lookup) ----------

struct XAuthState {
    access_token: String,
    refresh_token: String,
    blocked_until: Option<DateTime<Utc>>,
    /// The current pair has not reached the database yet.
    unsaved: bool,
}

/// A 429 asking for less than this is waited out inline; anything longer ends the sync.
const MAX_INLINE_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Parameter names for GET /2/tweets. X's prose guides still use the older names; its OpenAPI
/// document (2.175) lists only the second set. A 400 on one falls through to the other.
const LOOKUP_PARAMS: [[(&str, &str); 2]; 2] = [
    [
        (
            "tweet.fields",
            "created_at,author_id,lang,note_tweet,attachments,referenced_tweets",
        ),
        (
            "expansions",
            "author_id,attachments.media_keys,referenced_tweets.id,referenced_tweets.id.author_id,referenced_tweets.id.attachments.media_keys",
        ),
    ],
    [
        ("post.fields", "created_at,lang,note_post,attachments"),
        ("expansions", "author_id,attachments.media_keys,referenced_posts"),
    ],
];

pub type SaveTokensFn = Arc<dyn Fn(&str, &str) -> Result<(), String> + Send + Sync>;

pub struct XApiProvider {
    pub base_url: String,
    pub user_id: String,
    pub folder_id: String,
    pub folder_name: String,
    pub client_id: String,
    pub client_secret: String,
    pub save_tokens: Option<SaveTokensFn>,
    http: reqwest::Client,
    auth: Arc<Mutex<XAuthState>>,
}

impl XApiProvider {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        base_url: String,
        user_id: String,
        folder_id: String,
        folder_name: String,
        access_token: String,
        refresh_token: String,
        client_id: String,
        client_secret: String,
        save_tokens: Option<SaveTokensFn>,
    ) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| format!("build http client: {e}"))?;
        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            user_id,
            folder_id,
            folder_name,
            client_id,
            client_secret,
            save_tokens,
            http,
            auth: Arc::new(Mutex::new(XAuthState {
                access_token,
                refresh_token,
                blocked_until: None,
                unsaved: false,
            })),
        })
    }

    /// X refresh tokens are single use: once X answers, the old one is dead and the new pair
    /// exists only in this process. So the exchange runs in its own task (neither the 120 s sync
    /// budget nor a dropped request can cancel it), holds the auth lock (one exchange at a time,
    /// and `quiesce` can wait for it), and is saved before the new access token is used.
    async fn refresh(&self, rejected: String) -> Result<(), String> {
        #[derive(Deserialize)]
        struct TokenResp {
            #[serde(default)]
            access_token: String,
            #[serde(default)]
            refresh_token: String,
        }
        let auth = Arc::clone(&self.auth);
        let saver = self.save_tokens.clone();
        let (id, secret) = (self.client_id.clone(), self.client_secret.clone());
        let req = self.http.post(format!("{}/2/oauth2/token", self.base_url));
        tokio::spawn(async move {
            let mut st = auth.lock().await;
            if st.access_token != rejected {
                return Ok(()); // someone else already refreshed
            }
            if st.refresh_token.is_empty() {
                return Err("x token refresh failed: no refresh token".to_string());
            }
            let mut form = vec![
                ("grant_type", "refresh_token"),
                ("refresh_token", st.refresh_token.as_str()),
            ];
            let req = if secret.is_empty() {
                form.push(("client_id", id.as_str()));
                req
            } else {
                req.basic_auth(&id, Some(&secret))
            };
            let resp = req
                .form(&form)
                .send()
                .await
                .map_err(|e| format!("x token refresh network error: {e}"))?;
            let status = resp.status();
            let failed = || format!("x token refresh failed: status {}", status.as_u16());
            if !status.is_success() {
                return Err(failed());
            }
            let body = resp
                .bytes()
                .await
                .map_err(|e| format!("x token refresh read body: {e}"))?;
            let tokens: TokenResp = serde_json::from_slice(&body).map_err(|_| failed())?;
            if tokens.access_token.is_empty() {
                return Err(failed());
            }
            st.access_token = tokens.access_token;
            if !tokens.refresh_token.is_empty() {
                st.refresh_token = tokens.refresh_token;
            }
            st.unsaved = true;
            Self::persist(&mut st, saver.as_ref()).await
        })
        .await
        .map_err(|_| "x token refresh task failed".to_string())?
    }

    /// Retries while SQLite is busy. If it still fails the pair stays in memory, the sync reports
    /// the error instead of `ok: true`, and the next request tries to save it again.
    async fn persist(st: &mut XAuthState, saver: Option<&SaveTokensFn>) -> Result<(), String> {
        let mut last = String::new();
        if let Some(save) = saver {
            for wait_ms in [0, 500, 2000] {
                tokio::time::sleep(std::time::Duration::from_millis(wait_ms)).await;
                match save(&st.access_token, &st.refresh_token) {
                    Ok(()) => {
                        last.clear();
                        break;
                    }
                    Err(e) => last = e,
                }
            }
        }
        if last.is_empty() {
            st.unsaved = false;
            return Ok(());
        }
        eprintln!("error: new x tokens are only in memory, do not restart: {last}");
        Err(format!("new x tokens could not be saved: {last}"))
    }

    /// How long X asks us to wait. retry-after covers its 1 s, 15 min and 24 h windows.
    fn rate_limit_wait(headers: &HeaderMap) -> std::time::Duration {
        let num = |name: &str| -> Option<i64> {
            headers.get(name)?.to_str().ok()?.trim().parse().ok()
        };
        let secs = num("retry-after")
            .or_else(|| num("x-rate-limit-reset").map(|ts| ts - Utc::now().timestamp()))
            .unwrap_or(60);
        std::time::Duration::from_secs(secs.clamp(1, 86_400) as u64)
    }

    async fn get_json<T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<T, String> {
        {
            let mut st = self.auth.lock().await;
            if st.unsaved {
                Self::persist(&mut st, self.save_tokens.as_ref()).await?;
            }
            if let Some(until) = st.blocked_until {
                if Utc::now() < until {
                    return Err(format!("x api rate limited until {}", fmt_time(until)));
                }
            }
        }

        let mut url = Url::parse(&format!("{}{}", self.base_url, path))
            .map_err(|e| format!("build url: {e}"))?;
        if !query.is_empty() {
            let mut pairs = url.query_pairs_mut();
            for (k, v) in query {
                pairs.append_pair(k, v);
            }
        }

        let mut refreshed = false;
        for attempt in 0..3 {
            let token = {
                let st = self.auth.lock().await;
                st.access_token.clone()
            };
            if token.is_empty() {
                if !refreshed {
                    refreshed = true;
                    self.refresh(token).await?;
                    continue;
                }
                return Err("X_ACCESS_TOKEN is not set".to_string());
            }

            let resp = self
                .http
                .get(url.clone())
                .bearer_auth(&token)
                .send()
                .await
                .map_err(|e| format!("x api request failed: {e}"))?;
            let status = resp.status();
            let headers = resp.headers().clone();

            if status.as_u16() == 401 && !refreshed {
                refreshed = true;
                self.refresh(token).await?;
                continue;
            }
            if status.as_u16() == 429 {
                let wait = Self::rate_limit_wait(&headers);
                if attempt < 2 && wait <= MAX_INLINE_WAIT {
                    tokio::time::sleep(wait).await;
                    continue;
                }
                let until = Utc::now() + Duration::seconds(wait.as_secs() as i64);
                self.auth.lock().await.blocked_until = Some(until);
                return Err(format!("x api rate limited until {}", fmt_time(until)));
            }
            if status.is_server_error() && attempt < 2 {
                tokio::time::sleep(std::time::Duration::from_millis(400 * (1 << attempt))).await;
                continue;
            }

            let body = resp
                .bytes()
                .await
                .map_err(|e| format!("x api read body: {e}"))?;
            if body.len() > (32 << 20) {
                return Err("x api response too large".to_string());
            }
            if !status.is_success() {
                return Err(format!("x api {path} returned status {}", status.as_u16()));
            }
            return serde_json::from_slice(&body)
                .map_err(|e| format!("x api {path} decode json: {e}"));
        }
        Err(format!("x api {path} exhausted retries"))
    }

    async fn fetch_tweets_batch(&self, ids: &[String]) -> Result<XPostsResponse, String> {
        let mut last = Err("no lookup parameters".to_string());
        for names in LOOKUP_PARAMS {
            let mut query = vec![
                ("ids", ids.join(",")),
                ("user.fields", "name,username".to_string()),
                (
                    "media.fields",
                    "type,preview_image_url,duration_ms,width,height,variants".to_string(),
                ),
            ];
            query.extend(names.map(|(k, v)| (k, v.to_string())));
            last = self.get_json("/2/tweets", &query).await;
            if !matches!(&last, Err(e) if e.ends_with("status 400")) {
                break;
            }
        }
        last
    }
}

impl Provider for XApiProvider {
    fn name(&self) -> &'static str {
        "xapi"
    }

    fn fetch<'a>(
        &'a self,
        known: &'a HashMap<String, String>,
        full: bool,
    ) -> BoxFuture<'a, Result<FolderSnapshot, String>> {
        Box::pin(async move {
            #[derive(Deserialize)]
            struct FolderPage {
                #[serde(default)]
                data: Vec<FolderEntry>,
                meta: Option<FolderMeta>,
                #[serde(default)]
                errors: Vec<XApiError>,
            }
            #[derive(Deserialize)]
            struct FolderEntry {
                id: String,
            }
            #[derive(Deserialize)]
            struct FolderMeta {
                next_token: Option<String>,
            }

            let mut all_ids: Vec<String> = Vec::new();
            let mut next_token: Option<String> = None;
            let mut complete = true;
            let folder_path = format!(
                "/2/users/{}/bookmarks/folders/{}",
                self.user_id, self.folder_id
            );
            for _ in 0..200 {
                let mut q = vec![("max_results", "20".to_string())];
                if let Some(ref tok) = next_token {
                    q.push(("pagination_token", tok.clone()));
                }
                let page: FolderPage = self.get_json(&folder_path, &q).await?;
                if page.data.is_empty() && (page.meta.is_none() || !page.errors.is_empty()) {
                    let why = page.errors.first().map_or("no data", |e| e.title.as_str());
                    return Err(format!("x folder listing failed: {why}"));
                }
                complete &= page.errors.is_empty();
                for e in page.data {
                    if !e.id.is_empty() {
                        all_ids.push(e.id);
                    }
                }
                next_token = page.meta.and_then(|m| m.next_token).filter(|s| !s.is_empty());
                if next_token.is_none() {
                    break;
                }
            }
            complete &= next_token.is_none();

            let to_hydrate: Vec<String> = all_ids
                .iter()
                .filter(|id| full || !known.contains_key(*id))
                .cloned()
                .collect();

            let mut combined = XPostsResponse::default();
            for chunk in to_hydrate.chunks(100) {
                let batch = self.fetch_tweets_batch(chunk).await?;
                combined.data.extend(batch.data);
                combined.includes.media.extend(batch.includes.media);
                combined.includes.users.extend(batch.includes.users);
                combined.includes.tweets.extend(batch.includes.tweets);
                combined.includes.posts.extend(batch.includes.posts);
                combined.errors.extend(batch.errors);
            }

            // Look up every quoted post we still need: the quoting post has no video of its own
            // and the quoted post, its media or its author did not come back with the first call.
            let media: HashMap<String, XMedia> = combined
                .includes
                .media
                .iter()
                .map(|m| (m.media_key.clone(), m.clone()))
                .collect();
            let users: HashSet<&str> =
                combined.includes.users.iter().map(|u| u.id.as_str()).collect();
            let have: HashMap<&str, &XPost> = combined
                .data
                .iter()
                .chain(&combined.includes.tweets)
                .chain(&combined.includes.posts)
                .map(|p| (p.id.as_str(), p))
                .collect();
            let mut missing_quoted: Vec<String> = combined
                .data
                .iter()
                .filter(|p| pick_video(p.media_keys(), &media).is_none())
                .flat_map(|p| p.refs())
                .filter(|r| r.ref_type == "quoted")
                .filter(|r| {
                    have.get(r.id.as_str()).is_none_or(|q| {
                        !users.contains(q.author_id.as_str())
                            || q.media_keys().iter().any(|k| !media.contains_key(k))
                    })
                })
                .map(|r| r.id.clone())
                .collect();
            missing_quoted.sort();
            missing_quoted.dedup();
            for chunk in missing_quoted.chunks(100) {
                // A failure here must fail the sync: swallowing it reports the post as "no_video".
                let batch = self.fetch_tweets_batch(chunk).await?;
                combined.includes.posts.extend(batch.data);
                combined.includes.media.extend(batch.includes.media);
                combined.includes.users.extend(batch.includes.users);
            }

            let (items, skipped, unavailable) = normalize(&all_ids, &combined);
            Ok(FolderSnapshot {
                folder_id: self.folder_id.clone(),
                folder_name: self.folder_name.clone(),
                ids: all_ids,
                items,
                skipped,
                unavailable,
                complete,
            })
        })
    }

    fn quiesce<'a>(&'a self) -> BoxFuture<'a, ()> {
        Box::pin(async {
            // Flush any rotated tokens that failed to persist, then keep the lock so
            // no new exchange may start while the process is exiting.
            {
                let mut st = self.auth.lock().await;
                if st.unsaved {
                    let _ = Self::persist(&mut st, self.save_tokens.as_ref()).await;
                }
                std::mem::forget(st);
            }
        })
    }
}

/// Validate a pushed seed file: it must parse exactly like the fixture provider reads it,
/// and it must list at least one folder id (an empty listing would mark every video as
/// removed from the folder).
pub fn validate_seed(bytes: &[u8]) -> Result<(String, usize), String> {
    let ff: FixtureFile =
        serde_json::from_slice(bytes).map_err(|e| format!("seed is not a valid fixture JSON: {e}"))?;
    if ff.folder_ids.is_empty() {
        return Err("seed has no folder_ids".to_string());
    }
    Ok((ff.folder_id, ff.folder_ids.len()))
}
