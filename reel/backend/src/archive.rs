use crate::models::{Video, plex_filename};
use crate::store::{Store, StoreError};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::sync::{Mutex, mpsc, watch};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone)]
pub struct ArchiveJob {
    pub id: String,
    pub source_url: String,
    pub video_url: String,
    pub dest_path: PathBuf,
}

pub trait Archiver: Send + Sync {
    fn name(&self) -> &'static str;
    fn archive<'a>(&'a self, job: ArchiveJob) -> BoxFuture<'a, Result<i64, String>>;
}

/// MockArchiver writes a tiny valid-looking MP4 stub file for tests.
pub struct MockArchiver {
    pub delay: Duration,
    pub fail_ids: Vec<String>,
}

impl Default for MockArchiver {
    fn default() -> Self {
        Self {
            delay: Duration::from_millis(10),
            fail_ids: Vec::new(),
        }
    }
}

impl Archiver for MockArchiver {
    fn name(&self) -> &'static str {
        "mock"
    }

    fn archive<'a>(&'a self, job: ArchiveJob) -> BoxFuture<'a, Result<i64, String>> {
        let delay = self.delay;
        let should_fail = self.fail_ids.iter().any(|x| x == &job.id);
        Box::pin(async move {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            if should_fail {
                return Err("mock archive failure".to_string());
            }
            let part = part_path(&job.dest_path);
            // Minimal ftyp box + payload
            let payload = format!("\0\0\0\x18ftypmp42\0\0\0\0mp42isommock-video-{}", job.id);
            let bytes = payload.as_bytes();
            tokio::fs::write(&part, bytes)
                .await
                .map_err(|e| format!("write part: {e}"))?;
            tokio::fs::rename(&part, &job.dest_path)
                .await
                .map_err(|e| format!("rename part: {e}"))?;
            Ok(bytes.len() as i64)
        })
    }
}

/// X serves every video rendition from twimg.com; nothing else is ours to fetch.
pub fn is_x_media_url(u: &url::Url) -> bool {
    u.scheme() == "https"
        && u.port().is_none()
        && u.host_str().is_some_and(|h| h.ends_with(".twimg.com"))
}

/// yt-dlp fallback may only be pointed at an X status URL.
pub fn is_x_status_url(raw: &str) -> bool {
    let Ok(u) = url::Url::parse(raw) else {
        return false;
    };
    if u.scheme() != "https" || u.port().is_some() {
        return false;
    }
    matches!(
        u.host_str(),
        Some("x.com" | "www.x.com" | "twitter.com" | "www.twitter.com" | "mobile.twitter.com")
    )
}

fn archive_max_bytes() -> u64 {
    std::env::var("ARCHIVE_MAX_BYTES")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|&n| n > 0)
        .unwrap_or(8 * 1024 * 1024 * 1024)
}

/// Deletes the .part file on every exit path, including when the job future is dropped by the
/// 2 h timeout or by shutdown. After a successful rename there is nothing left to delete.
struct PartFile(PathBuf);

impl Drop for PartFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Streams the highest-bitrate MP4 to <name>.mp4.part, checks it, renames it into place, and
/// falls back to yt-dlp on the post URL (contract: PLEX_ARCHIVER=direct).
pub struct HttpArchiver {
    http: reqwest::Client,
    allow: fn(&url::Url) -> bool,
    fallback: Option<YtDlpArchiver>,
}

impl HttpArchiver {
    pub fn new(
        allow: fn(&url::Url) -> bool,
        fallback: Option<YtDlpArchiver>,
    ) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .read_timeout(Duration::from_secs(60)) // a stalled origin must not hold the worker
            .redirect(reqwest::redirect::Policy::custom(move |a| {
                if a.previous().len() < 5 && allow(a.url()) {
                    a.follow()
                } else {
                    a.error("redirect refused")
                }
            }))
            .build()
            .map_err(|e| format!("build archiver http client: {e}"))?;
        Ok(Self { http, allow, fallback })
    }

    async fn download(&self, job: &ArchiveJob) -> Result<i64, String> {
        let url = url::Url::parse(&job.video_url).map_err(|e| format!("invalid video_url: {e}"))?;
        if !(self.allow)(&url) {
            return Err("video_url is not an https twimg.com address".to_string());
        }
        let mut resp = self
            .http
            .get(url)
            .send()
            .await
            .map_err(|e| format!("download request failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("download failed with status {}", resp.status().as_u16()));
        }
        let is_video = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|t| t.starts_with("video/"));
        if !is_video {
            return Err("origin did not return a video".to_string());
        }
        let expected = resp.content_length();
        let max_bytes = archive_max_bytes();
        if expected.is_some_and(|n| n > max_bytes) {
            return Err(format!("download exceeds ARCHIVE_MAX_BYTES ({max_bytes})"));
        }
        let part = PartFile(part_path(&job.dest_path));
        let mut f = tokio::fs::File::create(&part.0)
            .await
            .map_err(|e| format!("create part file: {e}"))?;
        let mut total: u64 = 0;
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| format!("read stream chunk: {e}"))?
        {
            f.write_all(&chunk)
                .await
                .map_err(|e| format!("write part chunk: {e}"))?;
            total += chunk.len() as u64;
            if total > max_bytes {
                return Err(format!("download exceeds ARCHIVE_MAX_BYTES ({max_bytes})"));
            }
        }
        if total == 0 || expected.is_some_and(|n| n != total) {
            return Err(format!("incomplete download: {total} bytes, expected {expected:?}"));
        }
        f.sync_all().await.map_err(|e| format!("sync part: {e}"))?;
        drop(f);
        tokio::fs::rename(&part.0, &job.dest_path)
            .await
            .map_err(|e| format!("rename part: {e}"))?;
        Ok(total as i64)
    }
}

impl Archiver for HttpArchiver {
    fn name(&self) -> &'static str {
        "direct"
    }

    fn archive<'a>(&'a self, job: ArchiveJob) -> BoxFuture<'a, Result<i64, String>> {
        Box::pin(async move {
            match (self.download(&job).await, &self.fallback) {
                (Err(direct), Some(ytdlp)) => ytdlp
                    .archive(job)
                    .await
                    .map_err(|e| format!("direct: {direct}; yt-dlp: {e}")),
                (result, _) => result,
            }
        })
    }
}

/// YtDlpArchiver downloads max quality via yt-dlp without a shell.
pub struct YtDlpArchiver {
    pub bin: String,
    pub cookies_file: Option<PathBuf>,
}

impl Archiver for YtDlpArchiver {
    fn name(&self) -> &'static str {
        "ytdlp"
    }

    fn archive<'a>(&'a self, job: ArchiveJob) -> BoxFuture<'a, Result<i64, String>> {
        let bin = self.bin.clone();
        let cookies = self.cookies_file.clone();
        Box::pin(async move {
            if !is_x_status_url(&job.source_url) {
                return Err("source_url is not an https x.com/twitter.com status URL".to_string());
            }
            let part = PartFile(part_path(&job.dest_path));
            let mut cmd = Command::new(&bin);
            // Without this the child outlives the 2 h timeout and shutdown, and keeps writing to
            // the path the re-queued job is about to use.
            cmd.kill_on_drop(true);
            cmd.arg("--ignore-config")
                .arg("--quiet")
                .arg("--no-progress")
                .arg("--no-playlist")
                .arg("--no-part")
                .arg("-f")
                .arg("bestvideo[ext=mp4]+bestaudio[ext=m4a]/best[ext=mp4]/best")
                .arg("--merge-output-format")
                .arg("mp4")
                .arg("-o")
                .arg(&part.0);
            if let Some(c) = cookies {
                cmd.arg("--cookies").arg(c);
            }
            cmd.arg("--").arg(&job.source_url);
            let output = cmd
                .output()
                .await
                .map_err(|e| format!("spawn {bin}: {e}"))?;
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                return Err(format!("yt-dlp exit {}: {}", output.status, truncate_str(&stderr, 300)));
            }
            let meta = tokio::fs::metadata(&part.0)
                .await
                .map_err(|e| format!("stat part: {e}"))?;
            tokio::fs::rename(&part.0, &job.dest_path)
                .await
                .map_err(|e| format!("rename part: {e}"))?;
            if meta.len() > archive_max_bytes() {
                let _ = tokio::fs::remove_file(&job.dest_path).await;
                return Err("yt-dlp output exceeds ARCHIVE_MAX_BYTES".to_string());
            }
            Ok(meta.len() as i64)
        })
    }
}

fn part_path(dest: &Path) -> PathBuf {
    let mut s = dest.as_os_str().to_os_string();
    s.push(".part");
    PathBuf::from(s)
}

fn truncate_str(s: &str, max: usize) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() <= max {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[derive(Debug)]
pub enum EnqueueError {
    Disabled,
    NotFound,
    Internal(String),
}

pub struct ArchiveQueue {
    store: Arc<Store>,
    archiver: Option<Arc<dyn Archiver>>,
    dir: Option<PathBuf>,
    canonical_dir: Option<PathBuf>,
    tx: Option<mpsc::Sender<String>>,
    shutdown_tx: watch::Sender<bool>,
    worker_handle: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl ArchiveQueue {
    pub fn disabled(store: Arc<Store>) -> Arc<Self> {
        let (shutdown_tx, _) = watch::channel(false);
        Arc::new(Self {
            store,
            archiver: None,
            dir: None,
            canonical_dir: None,
            tx: None,
            shutdown_tx,
            worker_handle: Mutex::new(None),
        })
    }

    pub fn new(
        store: Arc<Store>,
        archiver: Option<Arc<dyn Archiver>>,
        dir: Option<PathBuf>,
    ) -> Result<Arc<Self>, String> {
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        match (archiver, dir) {
            (Some(arch), Some(d)) if !d.as_os_str().is_empty() => {
                std::fs::create_dir_all(&d)
                    .map_err(|e| format!("create archive dir {}: {e}", d.display()))?;
                let canonical = std::fs::canonicalize(&d)
                    .map_err(|e| format!("canonicalize archive dir {}: {e}", d.display()))?;
                let (tx, mut rx) = mpsc::channel::<String>(256);
                let store_w = Arc::clone(&store);
                let arch_w = Arc::clone(&arch);
                let dir_w = canonical.clone();

                let handle = tokio::spawn(async move {
                    loop {
                        let id = tokio::select! {
                            biased;
                            _ = shutdown_rx.wait_for(|stop| *stop) => break,
                            next = rx.recv() => match next {
                                Some(id) => id,
                                None => break,
                            },
                        };
                        // Dropping run_one closes the socket or kills yt-dlp. The row stays
                        // `downloading`, which the next start re-queues, as the contract requires.
                        tokio::select! {
                            biased;
                            _ = shutdown_rx.wait_for(|stop| *stop) => break,
                            _ = run_one(&store_w, &arch_w, &dir_w, &id) => {}
                        }
                    }
                });

                // Re-queue any items left queued/downloading from a prior run.
                if let Ok(pending) = store.pending_archive_ids() {
                    for id in pending {
                        let _ = tx.try_send(id);
                    }
                }

                Ok(Arc::new(Self {
                    store,
                    archiver: Some(arch),
                    dir: Some(d),
                    canonical_dir: Some(canonical),
                    tx: Some(tx),
                    shutdown_tx,
                    worker_handle: Mutex::new(Some(handle)),
                }))
            }
            _ => Ok(Self::disabled(store)),
        }
    }

    pub fn archiver_name(&self) -> &'static str {
        self.archiver.as_ref().map(|a| a.name()).unwrap_or("off")
    }

    pub fn canonical_dir(&self) -> Option<&Path> {
        self.canonical_dir.as_deref()
    }

    pub fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    pub async fn enqueue(&self, id: &str) -> Result<(Video, bool), EnqueueError> {
        let Some(tx) = &self.tx else {
            return Err(EnqueueError::Disabled);
        };
        let (v, newly_queued) = self.store.mark_plex_queued(id).map_err(|e| match e {
            StoreError::NotFound => EnqueueError::NotFound,
            other => EnqueueError::Internal(other.to_string()),
        })?;
        if newly_queued {
            tx.send(id.to_string())
                .await
                .map_err(|_| EnqueueError::Internal("archive queue closed".to_string()))?;
        }
        Ok((v, newly_queued))
    }

    pub async fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
        let handle = self.worker_handle.lock().await.take();
        if let Some(h) = handle {
            let _ = tokio::time::timeout(Duration::from_secs(5), h).await;
        }
    }
}

async fn run_one(store: &Arc<Store>, archiver: &Arc<dyn Archiver>, dir: &Path, id: &str) {
    let Some(v) = store.get(id) else {
        return;
    };
    let _ = store.set_plex_downloading(id);
    if let Err(e) = tokio::fs::create_dir_all(dir).await {
        let _ = store.set_plex_failed(id, &truncate_str(&e.to_string(), 500));
        return;
    }
    let dest = dir.join(plex_filename(&v.published_at, &v.author_handle, &v.id));
    let src = if v.video_source == "quoted_post" && !v.video_post_id.is_empty() {
        format!("https://x.com/i/status/{}", v.video_post_id)
    } else {
        v.source_url.clone()
    };
    let job = ArchiveJob {
        id: id.to_string(),
        source_url: src,
        video_url: v.video_url.clone(),
        dest_path: dest.clone(),
    };
    match tokio::time::timeout(Duration::from_secs(7200), archiver.archive(job)).await {
        Ok(Ok(bytes)) => {
            let abs = std::fs::canonicalize(&dest).unwrap_or(dest);
            let _ = store.set_plex_saved(id, &abs.to_string_lossy(), bytes);
        }
        Ok(Err(err)) => {
            let _ = store.set_plex_failed(id, &truncate_str(&err, 500));
        }
        Err(_) => {
            let _ = store.set_plex_failed(id, "archive timed out after 2h");
        }
    }
}
