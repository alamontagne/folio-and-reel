use crate::content::count_words;
use crate::models::{FolderSnapshot, Link, Media, QuotedPost, SourceItem, Unavailable, fmt_time};
use chrono::{DateTime, Duration, Utc};
use reqwest::header::HeaderMap;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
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
    fn quiesce<'a>(&'a self) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }
}

pub struct FixtureProvider {
    pub path: PathBuf,
    /// Newest seed pushed via POST /api/sync/seed (normally /data/to-read-live-seed.json).
    /// Checked on every fetch, so restarts and reloads keep using the latest pushed seed.
    pub live_path: Option<PathBuf>,
}

impl FixtureProvider {
    pub fn new(path: PathBuf, live_path: Option<PathBuf>) -> Self {
        Self { path, live_path }
    }

    /// Live pushed seed if it exists, otherwise the configured FIXTURE_PATH.
    pub fn effective_path(&self) -> PathBuf {
        if let Some(live) = &self.live_path {
            if live.is_file() {
                return live.clone();
            }
        }
        self.path.clone()
    }
}

/// Parse and validate a seed document (same schema the fixture provider reads).
pub fn validate_seed(bytes: &[u8]) -> Result<usize, String> {
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|e| format!("parse seed: {e}"))?;
    let Some(items) = value.get("items").and_then(|v| v.as_array()) else {
        return Err("seed must include an items array".to_string());
    };
    if items.is_empty() {
        return Err("seed items array is empty".to_string());
    }
    let ff: FixtureFile = serde_json::from_slice(bytes).map_err(|e| format!("parse seed: {e}"))?;
    Ok(ff.items.len())
}

#[derive(Deserialize)]
struct FixtureFile {
    #[serde(default)]
    folder_id: String,
    #[serde(default)]
    folder_name: String,
    #[serde(default)]
    items: Vec<SourceItem>,
    #[serde(default)]
    unavailable: Vec<Unavailable>,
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
            let path = self.effective_path();
            let bytes = tokio::fs::read(&path)
                .await
                .map_err(|e| format!("read fixture {}: {e}", path.display()))?;
            let ff: FixtureFile =
                serde_json::from_slice(&bytes).map_err(|e| format!("parse fixture: {e}"))?;
            let mut ids = Vec::with_capacity(ff.items.len() + ff.unavailable.len());
            let mut items = Vec::new();
            for it in ff.items {
                ids.push(it.id.clone());
                if known.contains_key(&it.id) && !full {
                    continue;
                }
                items.push(it);
            }
            for u in &ff.unavailable {
                ids.push(u.id.clone());
            }
            Ok(FolderSnapshot {
                folder_id: ff.folder_id,
                folder_name: ff.folder_name,
                ids,
                items,
                unavailable: ff.unavailable,
            })
        })
    }
}

struct XAuthState {
    access_token: String,
    refresh_token: String,
    blocked_until: Option<DateTime<Utc>>,
    unsaved: bool,
}

pub type SaveTokensFn = Arc<dyn Fn(&str, &str) -> Result<(), String> + Send + Sync>;

pub struct XApiProvider {
    pub base_url: String,
    pub user_id: String,
    pub folder_id: String,
    pub client_id: String,
    pub client_secret: String,
    pub save_tokens: Option<SaveTokensFn>,
    http: reqwest::Client,
    auth: Arc<Mutex<XAuthState>>,
    refresh_gate: Arc<Mutex<()>>,
}

async fn save_with_retry(saver: &Option<SaveTokensFn>, access: &str, refresh: &str) -> Result<(), String> {
    let Some(f) = saver else {
        return Ok(());
    };
    let mut last_err = String::new();
    for attempt in 0..5u32 {
        match f(access, refresh) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_err = e;
                let delay = 500u64 << attempt.min(3);
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            }
        }
    }
    eprintln!("x token save failed after retries: {last_err}");
    Err(last_err)
}

async fn read_capped_bytes(mut resp: reqwest::Response, cap: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| format!("x api read: {e}"))? {
        if out.len().saturating_add(chunk.len()) > cap {
            return Err("x api: response body too large".to_string());
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

impl XApiProvider {
    pub fn new(
        base_url: String,
        user_id: String,
        folder_id: String,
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
            refresh_gate: Arc::new(Mutex::new(())),
        })
    }

    async fn flush_unsaved(&self) {
        let pair = {
            let st = self.auth.lock().await;
            if !st.unsaved {
                return;
            }
            (st.access_token.clone(), st.refresh_token.clone())
        };
        if save_with_retry(&self.save_tokens, &pair.0, &pair.1)
            .await
            .is_ok()
        {
            let mut st = self.auth.lock().await;
            if st.access_token == pair.0 && st.refresh_token == pair.1 {
                st.unsaved = false;
            }
        }
    }

    // P0-1 fix: uncancellable detached single-flight token exchange + retryable DB save.
    async fn refresh(&self, used_access: &str) -> Result<(), String> {
        let http = self.http.clone();
        let auth = Arc::clone(&self.auth);
        let gate = Arc::clone(&self.refresh_gate);
        let saver = self.save_tokens.clone();
        let base_url = self.base_url.clone();
        let client_id = self.client_id.clone();
        let client_secret = self.client_secret.clone();
        let used = used_access.to_string();

        tokio::spawn(async move {
            let _guard = gate.lock_owned().await;
            let old_refresh = {
                let st = auth.lock().await;
                if st.access_token != used && !st.access_token.is_empty() {
                    return Ok(());
                }
                if st.refresh_token.is_empty() {
                    return Err("x token refresh failed: no refresh token".to_string());
                }
                st.refresh_token.clone()
            };

            let mut form = vec![
                ("grant_type", "refresh_token".to_string()),
                ("refresh_token", old_refresh.clone()),
            ];
            if client_secret.is_empty() {
                form.push(("client_id", client_id.clone()));
            }
            let url = format!("{base_url}/2/oauth2/token");
            let mut req = http.post(&url).form(&form);
            if !client_secret.is_empty() {
                req = req.basic_auth(&client_id, Some(&client_secret));
            }
            let resp = req
                .send()
                .await
                .map_err(|e| format!("x token refresh network error: {e}"))?;
            let status = resp.status();
            let body = read_capped_bytes(resp, 1 << 20).await?;
            if !status.is_success() {
                return Err(format!("x token refresh failed: status {}", status.as_u16()));
            }
            #[derive(Deserialize)]
            struct TokenResp {
                #[serde(default)]
                access_token: String,
                #[serde(default)]
                refresh_token: String,
            }
            let parsed: TokenResp = serde_json::from_slice(&body)
                .map_err(|_| format!("x token refresh failed: status {}", status.as_u16()))?;
            if parsed.access_token.is_empty() {
                return Err(format!("x token refresh failed: status {}", status.as_u16()));
            }
            let new_access = parsed.access_token;
            let new_refresh = if parsed.refresh_token.is_empty() {
                old_refresh
            } else {
                parsed.refresh_token
            };

            // Save to SQLite BEFORE publishing to memory; if save fails, mark unsaved
            // so next fetch() or quiesce() retries it.
            let saved = save_with_retry(&saver, &new_access, &new_refresh).await;
            let mut st = auth.lock().await;
            st.access_token = new_access;
            st.refresh_token = new_refresh;
            st.unsaved = saved.is_err();
            Ok(())
        })
        .await
        .map_err(|e| format!("refresh task panicked: {e}"))?
    }

    async fn get_json<T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<T, String> {
        let mut url = Url::parse(&format!("{}{}", self.base_url, path))
            .map_err(|e| format!("invalid url: {e}"))?;
        {
            let mut pairs = url.query_pairs_mut();
            for (k, v) in query {
                pairs.append_pair(k, v);
            }
        }

        let mut refreshed = false;
        for attempt in 0..=3u32 {
            let (token, has_refresh) = {
                let st = self.auth.lock().await;
                if let Some(until) = st.blocked_until {
                    if Utc::now() < until {
                        return Err(format!(
                            "X rate limit reached, try again after {}",
                            fmt_time(until)
                        ));
                    }
                }
                (st.access_token.clone(), !st.refresh_token.is_empty())
            };

            // If we only have a refresh token and no access token yet, refresh first.
            if token.is_empty() && has_refresh && !refreshed {
                self.refresh(&token).await?;
                refreshed = true;
                continue;
            }

            let resp = self
                .http
                .get(url.clone())
                .bearer_auth(&token)
                .send()
                .await;

            match resp {
                Ok(r) => {
                    let status = r.status().as_u16();
                    let headers = r.headers().clone();
                    let bytes = read_capped_bytes(r, 16 << 20).await?;
                    if status == 200 {
                        return serde_json::from_slice(&bytes)
                            .map_err(|e| format!("x api decode: {e}"));
                    }
                    if status == 401 && has_refresh && !refreshed {
                        self.refresh(&token).await?;
                        refreshed = true;
                        continue;
                    }
                    if status == 429 {
                        let until = rate_limit_reset(&headers, Utc::now());
                        let mut st = self.auth.lock().await;
                        st.blocked_until = Some(until);
                        return Err(format!(
                            "X rate limit reached, try again after {}",
                            fmt_time(until)
                        ));
                    }
                    if status < 500 {
                        return Err(x_problem(path, status, &bytes));
                    }
                    let err = x_problem(path, status, &bytes);
                    if attempt == 3 {
                        return Err(err);
                    }
                }
                Err(e) => {
                    if attempt == 3 {
                        return Err(format!("x api network error: {e}"));
                    }
                }
            }
            let backoff_ms = 500u64 << attempt;
            tokio::time::sleep(std::time::Duration::from_millis(backoff_ms)).await;
        }
        Err("x api: retries exhausted".to_string())
    }
}

fn rate_limit_reset(headers: &HeaderMap, now: DateTime<Utc>) -> DateTime<Utc> {
    if let Some(v) = headers.get("retry-after").and_then(|h| h.to_str().ok()) {
        if let Ok(secs) = v.trim().parse::<i64>() {
            if secs > 0 {
                // Clamp to 24h so a malformed huge Retry-After cannot panic or lock out forever
                return now + Duration::seconds(secs.min(86_400));
            }
        }
    }
    if let Some(v) = headers
        .get("x-rate-limit-reset")
        .and_then(|h| h.to_str().ok())
    {
        if let Ok(epoch) = v.trim().parse::<i64>() {
            if epoch > now.timestamp() {
                let capped = epoch.min(now.timestamp() + 86_400);
                if let Some(dt) = DateTime::from_timestamp(capped, 0) {
                    return dt;
                }
            }
        }
    }
    now + Duration::minutes(15)
}

fn x_problem(path: &str, status: u16, body: &[u8]) -> String {
    #[derive(Deserialize, Default)]
    struct Prob {
        #[serde(rename = "type", default)]
        kind: String,
        #[serde(default)]
        title: String,
        #[serde(default)]
        detail: String,
    }
    let e: Prob = serde_json::from_slice(body).unwrap_or_default();
    eprintln!("x api {path}: {status} {}: {}", e.title, e.detail);
    let tail = e.kind.rsplit('/').next().unwrap_or("");
    format!("x api: status {status} {tail}")
}

#[derive(Deserialize)]
struct XError {
    #[serde(default)]
    resource_id: String,
    #[serde(default)]
    value: String,
    #[serde(rename = "type", default)]
    kind: String,
}

#[derive(Deserialize)]
struct XFolderPage {
    #[serde(default)]
    data: Vec<XIdOnly>,
    #[serde(default)]
    meta: XFolderMeta,
    #[serde(default)]
    errors: Vec<XError>,
}

#[derive(Deserialize)]
struct XIdOnly {
    id: String,
}

#[derive(Deserialize, Default)]
struct XFolderMeta {
    #[serde(default)]
    next_token: String,
    result_count: Option<i64>,
}

#[derive(Deserialize, Clone)]
pub struct XUrlEntity {
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub expanded_url: String,
    #[serde(default)]
    pub display_url: String,
}

#[derive(Deserialize, Clone)]
pub struct XEntities {
    #[serde(default)]
    pub urls: Vec<XUrlEntity>,
}

#[derive(Deserialize, Clone)]
struct XNoteTweet {
    #[serde(default)]
    text: String,
    entities: Option<XEntities>,
}

#[derive(Deserialize, Clone)]
struct XArticle {
    #[serde(default)]
    title: String,
    #[serde(default)]
    preview_text: String,
    #[serde(default)]
    plain_text: String,
}

#[derive(Deserialize, Clone)]
struct XRefTweet {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    id: String,
}

#[derive(Deserialize, Clone)]
struct XAttachments {
    #[serde(default)]
    media_keys: Vec<String>,
}

// P1-9: accept both legacy tweet field names and X OpenAPI v2.175 post field names
#[derive(Deserialize, Clone)]
struct XPost {
    id: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    created_at: String,
    #[serde(default)]
    author_id: String,
    #[serde(default)]
    lang: String,
    note_tweet: Option<XNoteTweet>,
    note_post: Option<XNoteTweet>,
    article: Option<XArticle>,
    entities: Option<XEntities>,
    #[serde(default)]
    referenced_tweets: Vec<XRefTweet>,
    #[serde(default)]
    referenced_posts: Vec<XRefTweet>,
    attachments: Option<XAttachments>,
}

#[derive(Deserialize)]
struct XUser {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    username: String,
}

#[derive(Deserialize)]
struct XMedia {
    media_key: String,
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    preview_image_url: String,
}

#[derive(Deserialize, Default)]
struct XIncludes {
    #[serde(default)]
    users: Vec<XUser>,
    #[serde(default)]
    tweets: Vec<XPost>,
    #[serde(default)]
    posts: Vec<XPost>,
    #[serde(default)]
    media: Vec<XMedia>,
}

#[derive(Deserialize)]
struct XPostsResp {
    #[serde(default)]
    data: Vec<XPost>,
    #[serde(default)]
    includes: XIncludes,
    #[serde(default)]
    errors: Vec<XError>,
}

impl Provider for XApiProvider {
    fn name(&self) -> &'static str {
        "xapi"
    }

    fn quiesce<'a>(&'a self) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let _g = self.refresh_gate.lock().await;
            self.flush_unsaved().await;
        })
    }

    fn fetch<'a>(
        &'a self,
        known: &'a HashMap<String, String>,
        full: bool,
    ) -> BoxFuture<'a, Result<FolderSnapshot, String>> {
        Box::pin(async move {
            self.flush_unsaved().await;
            {
                let st = self.auth.lock().await;
                if st.access_token.is_empty() && st.refresh_token.is_empty() {
                    return Err("X_ACCESS_TOKEN is not set".to_string());
                }
            }

            let mut snap = FolderSnapshot {
                folder_id: self.folder_id.clone(),
                folder_name: "To read".to_string(),
                ids: Vec::new(),
                items: Vec::new(),
                unavailable: Vec::new(),
            };
            let mut token = String::new();
            let mut listed = HashSet::new();
            let folder_path = format!(
                "/2/users/{}/bookmarks/folders/{}",
                self.user_id, self.folder_id
            );

            for _page in 0..100 {
                let mut q = vec![("max_results", "20".to_string())];
                if !token.is_empty() {
                    q.push(("pagination_token", token.clone()));
                }
                let fp: XFolderPage = self.get_json(&folder_path, &q).await?;
                if !fp.errors.is_empty() {
                    let tail = fp.errors[0].kind.rsplit('/').next().unwrap_or("error");
                    return Err(format!("x api: folder listing failed: {tail}"));
                }
                if fp.data.is_empty() && fp.meta.result_count.is_none() && token.is_empty() {
                    return Err(
                        "x api: folder listing had neither posts nor a result_count".to_string()
                    );
                }
                for d in fp.data {
                    if listed.insert(d.id.clone()) {
                        snap.ids.push(d.id);
                    }
                }
                token = fp.meta.next_token;
                if token.is_empty() {
                    break;
                }
            }
            if !token.is_empty() {
                return Err(
                    "x api: folder has more pages than this server reads; nothing was changed"
                        .to_string(),
                );
            }

            let need: Vec<String> = snap
                .ids
                .iter()
                .filter(|id| full || !known.contains_key(*id))
                .cloned()
                .collect();

            for chunk in need.chunks(100) {
                let q = vec![
                    ("ids", chunk.join(",")),
                    (
                        "tweet.fields",
                        "article,note_tweet,created_at,author_id,entities,referenced_tweets,attachments,lang"
                            .to_string(),
                    ),
                    (
                        "expansions",
                        "author_id,referenced_tweets.id,referenced_tweets.id.author_id,attachments.media_keys"
                            .to_string(),
                    ),
                    ("user.fields", "name,username".to_string()),
                    ("media.fields", "type,url,preview_image_url".to_string()),
                ];
                let pr: XPostsResp = self.get_json("/2/tweets", &q).await?;
                let mut users: HashMap<String, (String, String)> = HashMap::new();
                for u in pr.includes.users {
                    users.insert(u.id, (u.name, u.username));
                }
                let mut quoted: HashMap<String, XPost> = HashMap::new();
                for t in pr.includes.tweets.into_iter().chain(pr.includes.posts.into_iter()) {
                    quoted.insert(t.id.clone(), t);
                }
                let mut media: HashMap<String, Media> = HashMap::new();
                for m in pr.includes.media {
                    let chosen = if !m.url.is_empty() {
                        Some(m.url)
                    } else if !m.preview_image_url.is_empty() {
                        Some(m.preview_image_url)
                    } else {
                        None
                    };
                    media.insert(
                        m.media_key.clone(),
                        Media {
                            media_key: m.media_key,
                            r#type: m.kind,
                            url: chosen,
                        },
                    );
                }
                let mut pending: HashSet<String> = chunk.iter().cloned().collect();
                for p in pr.data {
                    pending.remove(&p.id);
                    snap.items
                        .push(normalize_x_post(&p, &users, &quoted, &media));
                }
                for e in pr.errors {
                    let id = if !e.resource_id.is_empty() {
                        e.resource_id
                    } else {
                        e.value
                    };
                    if !pending.remove(&id) {
                        continue;
                    }
                    let reason = if e.kind.contains("not-authorized") {
                        "not_authorized"
                    } else if e.kind.contains("not-found") {
                        "not_found"
                    } else {
                        "unavailable"
                    };
                    snap.unavailable.push(Unavailable {
                        id,
                        reason: reason.to_string(),
                    });
                }
                for id in chunk {
                    if pending.contains(id) {
                        snap.unavailable.push(Unavailable {
                            id: id.clone(),
                            reason: "unavailable".to_string(),
                        });
                    }
                }
            }
            Ok(snap)
        })
    }
}

pub fn is_x_url(raw: &str) -> bool {
    let Ok(u) = Url::parse(raw) else {
        return false;
    };
    let Some(h) = u.host_str() else {
        return false;
    };
    let h = h.to_lowercase();
    for d in ["x.com", "twitter.com", "t.co"] {
        if h == d || h.ends_with(&format!(".{d}")) {
            return true;
        }
    }
    false
}

// Decode &amp; LAST so literal "&amp;lt;b&amp;gt;" stays "&lt;b&gt;" instead of becoming "<b>".
pub fn clean_text(s: &str, ents: Option<&XEntities>, drop_ids: &[&str]) -> String {
    let mut out = s
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&");
    if let Some(e) = ents {
        for u in &e.urls {
            let mut label = u.display_url.as_str();
            for id in drop_ids {
                if is_x_url(&u.expanded_url)
                    && format!("{}/", u.expanded_url).contains(&format!("/status/{id}/"))
                {
                    label = "";
                }
            }
            if !u.url.is_empty() {
                out = out.replace(&u.url, label);
            }
        }
    }
    out.trim().to_string()
}

fn first_non_empty<'a>(vals: &[&'a str]) -> String {
    for v in vals {
        if !v.trim().is_empty() {
            return (*v).to_string();
        }
    }
    String::new()
}

fn normalize_x_post(
    p: &XPost,
    users: &HashMap<String, (String, String)>,
    quoted: &HashMap<String, XPost>,
    media: &HashMap<String, Media>,
) -> SourceItem {
    let (author_name, author_handle) = users
        .get(&p.author_id)
        .cloned()
        .unwrap_or_else(|| (String::new(), String::new()));

    let published_at = DateTime::parse_from_rfc3339(&p.created_at)
        .map(|dt| fmt_time(dt.with_timezone(&Utc)))
        .unwrap_or_else(|_| p.created_at.clone());

    let source_url = if !author_handle.is_empty() {
        format!("https://x.com/{author_handle}/status/{}", p.id)
    } else {
        format!("https://x.com/i/status/{}", p.id)
    };

    let refs: &[XRefTweet] = if !p.referenced_tweets.is_empty() {
        &p.referenced_tweets
    } else {
        &p.referenced_posts
    };

    let mut drop_ids: Vec<&str> = vec![p.id.as_str()];
    for r in refs {
        drop_ids.push(r.id.as_str());
    }

    let note = p.note_tweet.as_ref().or(p.note_post.as_ref());
    let mut ents = p.entities.as_ref();
    let (mut content_type, title, body_text) = if let Some(ref art) = p.article {
        let cleaned = clean_text(&p.text, p.entities.as_ref(), &drop_ids);
        let body = first_non_empty(&[&art.plain_text, &art.preview_text, &cleaned]);
        ("x_article".to_string(), Some(art.title.clone()), body)
    } else if let Some(note) = note {
        if note.entities.is_some() {
            ents = note.entities.as_ref();
        }
        let body = clean_text(&note.text, ents, &drop_ids);
        ("long_post".to_string(), None, body)
    } else {
        let body = clean_text(&p.text, ents, &drop_ids);
        ("post".to_string(), None, body)
    };

    let mut links = Vec::new();
    if let Some(e) = ents {
        for u in &e.urls {
            if u.expanded_url.is_empty() || is_x_url(&u.expanded_url) {
                continue;
            }
            links.push(Link {
                url: u.expanded_url.clone(),
                label: u.display_url.clone(),
            });
        }
    }

    let mut external_url = None;
    if content_type != "x_article" && !links.is_empty() && count_words(&body_text) < 80 {
        content_type = "external_link".to_string();
        external_url = Some(links[0].url.clone());
    } else if !links.is_empty() {
        external_url = Some(links[0].url.clone());
    }

    let mut quoted_post = None;
    for r in refs {
        if r.kind == "quoted" {
            if let Some(q) = quoted.get(&r.id) {
                let mut qtext = clean_text(&q.text, q.entities.as_ref(), &[q.id.as_str()]);
                let qhandle = users
                    .get(&q.author_id)
                    .map(|u| u.1.clone())
                    .unwrap_or_default();
                if let Some(n) = q.note_tweet.as_ref().or(q.note_post.as_ref()) {
                    qtext = clean_text(&n.text, n.entities.as_ref(), &[q.id.as_str()]);
                }
                if let Some(ref a) = q.article {
                    qtext = first_non_empty(&[&a.title, &qtext]);
                }
                quoted_post = Some(QuotedPost {
                    id: q.id.clone(),
                    author_handle: qhandle,
                    text: qtext,
                });
            }
        }
    }

    let mut media_out = Vec::new();
    if let Some(ref att) = p.attachments {
        for k in &att.media_keys {
            if let Some(m) = media.get(k) {
                media_out.push(m.clone());
            } else {
                media_out.push(Media {
                    media_key: k.clone(),
                    r#type: String::new(),
                    url: None,
                });
            }
        }
    }

    SourceItem {
        id: p.id.clone(),
        content_type,
        title,
        author_name,
        author_handle,
        published_at,
        source_url,
        external_url,
        lang: p.lang.clone(),
        body_text,
        links,
        quoted_post,
        media: media_out,
    }
}
