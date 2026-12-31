use crate::models::{
    ListQuery, MonthBucket, NavItem, ProgressPatch, Stats, Video, VideoDetail, WATCH_THRESHOLD,
    fmt_time, round3, round4,
};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::Path;
use std::sync::{Mutex, RwLock};

/// Longest position or duration accepted from a client: 7 days.
const MAX_MEDIA_SECS: f64 = 604_800.0;

#[derive(Debug)]
pub enum StoreError {
    BadRequest(String),
    NotFound,
    Internal(String),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::BadRequest(s) => write!(f, "{s}"),
            StoreError::NotFound => write!(f, "no such video"),
            StoreError::Internal(s) => write!(f, "{s}"),
        }
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        StoreError::Internal(e.to_string())
    }
}

#[derive(Clone)]
pub struct VideoEntry {
    pub video: Video,
    pub lang: String,
    pub variants_json: String,
    pub quoted_post_json: Option<String>,
    pub search_blob: String,
    pub content_hash: String,
}

#[derive(Default)]
struct Index {
    entries: Vec<VideoEntry>,
    by_id: HashMap<String, usize>,
    pub_order: Vec<usize>,
    last_sync_at: Option<String>,
}

impl Index {
    fn rebuild_order(&mut self) {
        self.by_id.clear();
        for (i, e) in self.entries.iter().enumerate() {
            self.by_id.insert(e.video.id.clone(), i);
        }
        self.pub_order = (0..self.entries.len()).collect();
        let entries = &self.entries;
        self.pub_order.sort_by(|&a, &b| {
            entries[b]
                .video
                .published_at
                .cmp(&entries[a].video.published_at)
                .then_with(|| entries[b].video.id.cmp(&entries[a].video.id))
        });
    }
}

pub struct Store {
    conn: Mutex<Connection>,
    index: RwLock<Index>,
    _lock_file: Option<std::fs::File>,
}

pub fn token_origin(seed: &str) -> String {
    let trimmed = seed.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let digest = Sha256::digest(trimmed.as_bytes());
    hex::encode(&digest[..12])
}

/// The database holds X OAuth tokens. SQLite gives -wal and -shm the mode of the main file, so
/// creating that file as 0600 covers new databases; the loop repairs existing ones.
fn restrict_to_owner(path: &str) -> std::io::Result<()> {
    #[cfg(unix)]
    if path != ":memory:" {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(path)?;
        for suffix in ["", "-wal", "-shm"] {
            let f = format!("{path}{suffix}");
            if Path::new(&f).exists() {
                std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600))?;
            }
        }
    }
    Ok(())
}
fn make_search_blob(title: &str, text: &str, author_name: &str, author_handle: &str) -> String {
    let mut s = String::with_capacity(
        title.len() + text.len() + author_name.len() + author_handle.len() + 4,
    );
    s.push_str(&title.to_lowercase());
    s.push('\n');
    s.push_str(&text.to_lowercase());
    s.push('\n');
    s.push_str(&author_name.to_lowercase());
    s.push('\n');
    s.push_str(&author_handle.to_lowercase());
    s
}

impl Store {
    pub fn open(path: &str) -> Result<Self, String> {
        if let Some(parent) = Path::new(path).parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("create db dir {}: {e}", parent.display()))?;
            }
        }
        restrict_to_owner(path).map_err(|e| format!("restrict db file {path}: {e}"))?;
        let mut lock_file = None;
        if path != ":memory:" {
            let lock_path = format!("{path}.lock");
            let lf = std::fs::OpenOptions::new()
                .create(true)
                .read(true)
                .write(true)
                .open(&lock_path)
                .map_err(|e| format!("open db lock {lock_path}: {e}"))?;
            fs2::FileExt::try_lock_exclusive(&lf)
                .map_err(|e| format!("database {path} is already locked by another process: {e}"))?;
            lock_file = Some(lf);
        }
        let conn = Connection::open(path).map_err(|e| format!("open db {path}: {e}"))?;
        // `videos` without `video_progress` was written by another version. CREATE TABLE IF NOT
        // EXISTS would keep it, and its watch state would silently read as "unread".
        let has_table = |name: &str| {
            conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
                [name],
                |r| r.get::<_, bool>(0),
            )
            .map_err(|e| format!("inspect schema: {e}"))
        };
        if has_table("videos")? && !has_table("video_progress")? {
            return Err(format!(
                "{path} was created by another version of Reel; migrate it or set a new DB_PATH"
            ));
        }
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;
             PRAGMA foreign_keys = ON;
             PRAGMA temp_store = MEMORY;
             PRAGMA cache_size = -16000;",
        )
        .map_err(|e| format!("db pragmas: {e}"))?;

        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS videos (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                text TEXT NOT NULL,
                author_name TEXT NOT NULL,
                author_handle TEXT NOT NULL,
                published_at TEXT NOT NULL,
                bookmarked_at TEXT NOT NULL,
                bookmarked_at_estimated INTEGER NOT NULL DEFAULT 1,
                duration_sec REAL NOT NULL DEFAULT 0,
                thumbnail_url TEXT,
                video_url TEXT NOT NULL,
                hls_url TEXT,
                video_width INTEGER,
                video_height INTEGER,
                video_bitrate INTEGER,
                source_url TEXT NOT NULL,
                media_key TEXT NOT NULL DEFAULT '',
                video_source TEXT NOT NULL DEFAULT 'post',
                video_post_id TEXT NOT NULL DEFAULT '',
                lang TEXT NOT NULL DEFAULT '',
                variants_json TEXT NOT NULL DEFAULT '[]',
                quoted_post_json TEXT,
                in_folder INTEGER NOT NULL DEFAULT 1,
                content_hash TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS video_progress (
                video_id TEXT PRIMARY KEY REFERENCES videos(id) ON DELETE CASCADE,
                current_time_sec REAL NOT NULL DEFAULT 0,
                max_time_sec REAL NOT NULL DEFAULT 0,
                progress REAL NOT NULL DEFAULT 0,
                duration_override REAL,
                status TEXT NOT NULL DEFAULT 'unread',
                completed_reason TEXT,
                completed_at TEXT,
                last_played_at TEXT,
                plex_status TEXT NOT NULL DEFAULT 'none',
                plex_path TEXT,
                plex_error TEXT,
                plex_saved_at TEXT,
                plex_bytes INTEGER,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS meta (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_videos_published ON videos(published_at DESC);
            CREATE INDEX IF NOT EXISTS idx_progress_status ON video_progress(status);
            CREATE INDEX IF NOT EXISTS idx_progress_completed ON video_progress(completed_at DESC);
            CREATE INDEX IF NOT EXISTS idx_progress_plex ON video_progress(plex_status);",
        )
        .map_err(|e| format!("init schema: {e}"))?;

        let store = Self {
            conn: Mutex::new(conn),
            index: RwLock::new(Index::default()),
            _lock_file: lock_file,
        };
        store.reload_index().map_err(|e| format!("load index: {e}"))?;
        Ok(store)
    }

    pub fn reload_index(&self) -> Result<(), StoreError> {
        let conn = self.conn.lock().map_err(|_| StoreError::Internal("db lock poisoned".into()))?;
        let mut stmt = conn.prepare_cached(
            "SELECT
                v.id, v.title, v.text, v.author_name, v.author_handle,
                v.published_at, v.bookmarked_at, v.bookmarked_at_estimated,
                COALESCE(p.duration_override, v.duration_sec) AS eff_dur,
                v.thumbnail_url, v.video_url, v.hls_url,
                v.video_width, v.video_height, v.video_bitrate,
                v.source_url, v.media_key, v.video_source, v.video_post_id,
                v.lang, v.variants_json, v.quoted_post_json, v.in_folder, v.content_hash,
                COALESCE(p.current_time_sec, 0),
                COALESCE(p.max_time_sec, 0),
                COALESCE(p.progress, 0),
                COALESCE(p.status, 'unread'),
                p.completed_reason, p.completed_at, p.last_played_at,
                COALESCE(p.plex_status, 'none'),
                p.plex_path, p.plex_error, p.plex_saved_at, p.plex_bytes
             FROM videos v
             LEFT JOIN video_progress p ON p.video_id = v.id",
        )?;

        let rows = stmt.query_map([], |r| {
            let id: String = r.get(0)?;
            let title: String = r.get(1)?;
            let text: String = r.get(2)?;
            let author_name: String = r.get(3)?;
            let author_handle: String = r.get(4)?;
            let published_at: String = r.get(5)?;
            let bookmarked_at: String = r.get(6)?;
            let est: i64 = r.get(7)?;
            let duration_sec: f64 = r.get(8)?;
            let thumbnail_url: Option<String> = r.get(9)?;
            let video_url: String = r.get(10)?;
            let hls_url: Option<String> = r.get(11)?;
            let video_width: Option<i32> = r.get(12)?;
            let video_height: Option<i32> = r.get(13)?;
            let video_bitrate: Option<i64> = r.get(14)?;
            let source_url: String = r.get(15)?;
            let media_key: String = r.get(16)?;
            let video_source: String = r.get(17)?;
            let video_post_id: String = r.get(18)?;
            let lang: String = r.get(19)?;
            let variants_json: String = r.get(20)?;
            let quoted_post_json: Option<String> = r.get(21)?;
            let in_folder: i64 = r.get(22)?;
            let content_hash: String = r.get(23)?;
            let current_time_sec: f64 = r.get(24)?;
            let max_time_sec: f64 = r.get(25)?;
            let progress: f64 = r.get(26)?;
            let status: String = r.get(27)?;
            let completed_reason: Option<String> = r.get(28)?;
            let completed_at: Option<String> = r.get(29)?;
            let last_played_at: Option<String> = r.get(30)?;
            let plex_status: String = r.get(31)?;
            let plex_path: Option<String> = r.get(32)?;
            let plex_error: Option<String> = r.get(33)?;
            let plex_saved_at: Option<String> = r.get(34)?;
            let plex_bytes: Option<i64> = r.get(35)?;

            let search_blob = make_search_blob(&title, &text, &author_name, &author_handle);
            let video = Video {
                id,
                title,
                text,
                author_name,
                author_handle,
                published_at,
                bookmarked_at,
                bookmarked_at_estimated: est == 1,
                duration_sec,
                thumbnail_url,
                video_url,
                hls_url,
                video_width,
                video_height,
                video_bitrate,
                source_url,
                media_key,
                video_source,
                video_post_id,
                current_time_sec,
                max_time_sec,
                progress,
                status,
                completed_reason,
                completed_at,
                last_played_at,
                plex_status,
                plex_path,
                plex_error,
                plex_saved_at,
                plex_bytes,
                in_folder: in_folder == 1,
            };
            Ok(VideoEntry {
                video,
                lang,
                variants_json,
                quoted_post_json,
                search_blob,
                content_hash,
            })
        })?;

        let mut entries = Vec::new();
        for row in rows {
            entries.push(row?);
        }

        let last_sync_at: Option<String> = conn
            .query_row("SELECT value FROM meta WHERE key = 'last_sync_at'", [], |r| r.get(0))
            .optional()?;

        let mut idx = self
            .index
            .write()
            .map_err(|_| StoreError::Internal("index lock poisoned".into()))?;
        idx.entries = entries;
        idx.last_sync_at = last_sync_at;
        idx.rebuild_order();
        Ok(())
    }

    pub fn checkpoint_wal(&self) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|_| "db lock poisoned".to_string())?;
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .map_err(|e| format!("wal_checkpoint: {e}"))
    }

    pub fn last_sync_at(&self) -> Option<String> {
        self.index.read().ok().and_then(|idx| idx.last_sync_at.clone())
    }

    pub fn count(&self) -> usize {
        self.index.read().map(|i| i.entries.len()).unwrap_or(0)
    }

    pub fn known_hashes(&self) -> Result<HashMap<String, String>, String> {
        let idx = self
            .index
            .read()
            .map_err(|_| "index lock poisoned".to_string())?;
        let mut out = HashMap::with_capacity(idx.entries.len());
        for e in &idx.entries {
            out.insert(e.video.id.clone(), e.content_hash.clone());
        }
        Ok(out)
    }

    pub fn get(&self, id: &str) -> Option<Video> {
        let idx = self.index.read().ok()?;
        let &pos = idx.by_id.get(id)?;
        Some(idx.entries[pos].video.clone())
    }

    pub fn detail(&self, id: &str) -> Option<VideoDetail> {
        let idx = self.index.read().ok()?;
        let &pos = idx.by_id.get(id)?;
        let e = &idx.entries[pos];

        let order_pos = idx.pub_order.iter().position(|&p| p == pos);
        let prev = order_pos.and_then(|op| {
            if op > 0 {
                let pe = &idx.entries[idx.pub_order[op - 1]];
                Some(NavItem {
                    id: pe.video.id.clone(),
                    title: pe.video.title.clone(),
                })
            } else {
                None
            }
        });
        let next = order_pos.and_then(|op| {
            if op + 1 < idx.pub_order.len() {
                let ne = &idx.entries[idx.pub_order[op + 1]];
                Some(NavItem {
                    id: ne.video.id.clone(),
                    title: ne.video.title.clone(),
                })
            } else {
                None
            }
        });

        let variants_raw = if e.variants_json.is_empty() {
            RawValue::from_string("[]".to_string()).unwrap()
        } else {
            RawValue::from_string(e.variants_json.clone())
                .unwrap_or_else(|_| RawValue::from_string("[]".to_string()).unwrap())
        };
        let quoted_raw = match &e.quoted_post_json {
            Some(q) if !q.is_empty() => RawValue::from_string(q.clone())
                .unwrap_or_else(|_| RawValue::from_string("null".to_string()).unwrap()),
            _ => RawValue::from_string("null".to_string()).unwrap(),
        };

        Some(VideoDetail {
            video: e.video.clone(),
            lang: e.lang.clone(),
            variants: variants_raw,
            quoted_post: quoted_raw,
            prev_id: prev.as_ref().map(|p| p.id.clone()),
            next_id: next.as_ref().map(|n| n.id.clone()),
            prev,
            next,
        })
    }

    pub fn counts(&self) -> (HashMap<String, usize>, HashMap<String, usize>) {
        let mut counts = HashMap::from([
            ("unread".to_string(), 0usize),
            ("in_progress".to_string(), 0usize),
            ("watched".to_string(), 0usize),
            ("all".to_string(), 0usize),
        ]);
        let mut plex = HashMap::from([
            ("none".to_string(), 0usize),
            ("queued".to_string(), 0usize),
            ("downloading".to_string(), 0usize),
            ("saved".to_string(), 0usize),
            ("failed".to_string(), 0usize),
        ]);
        if let Ok(idx) = self.index.read() {
            counts.insert("all".to_string(), idx.entries.len());
            for e in &idx.entries {
                if let Some(c) = counts.get_mut(&e.video.status) {
                    *c += 1;
                }
                if let Some(p) = plex.get_mut(&e.video.plex_status) {
                    *p += 1;
                }
            }
        }
        (counts, plex)
    }

    pub fn list(&self, q: &ListQuery) -> (Vec<Video>, usize) {
        let Ok(idx) = self.index.read() else {
            return (Vec::new(), 0);
        };
        let needle = q.q.trim().to_lowercase();
        let mut matched: Vec<usize> = Vec::with_capacity(idx.entries.len());
        for &pos in &idx.pub_order {
            let e = &idx.entries[pos];
            let v = &e.video;
            let status_ok = match q.status.as_str() {
                "all" => true,
                "open" => v.status == "unread" || v.status == "in_progress",
                other => v.status == other,
            };
            if !status_ok {
                continue;
            }
            if q.plex_status != "all" && v.plex_status != q.plex_status {
                continue;
            }
            if !needle.is_empty() && !e.search_blob.contains(&needle) {
                continue;
            }
            matched.push(pos);
        }

        let desc = q.order == "desc";
        if !(q.sort == "published_at" && desc) {
            let entries = &idx.entries;
            matched.sort_by(|&a, &b| {
                let va = &entries[a].video;
                let vb = &entries[b].video;
                let ord = match q.sort.as_str() {
                    "published_at" => va.published_at.cmp(&vb.published_at),
                    "bookmarked_at" => va.bookmarked_at.cmp(&vb.bookmarked_at),
                    "title" => va.title.to_lowercase().cmp(&vb.title.to_lowercase()),
                    "duration_sec" => va
                        .duration_sec
                        .partial_cmp(&vb.duration_sec)
                        .unwrap_or(Ordering::Equal),
                    "progress" => va
                        .progress
                        .partial_cmp(&vb.progress)
                        .unwrap_or(Ordering::Equal),
                    "last_played_at" => {
                        let la = va.last_played_at.as_deref().unwrap_or("");
                        let lb = vb.last_played_at.as_deref().unwrap_or("");
                        la.cmp(lb)
                    }
                    _ => va.published_at.cmp(&vb.published_at),
                };
                let directed = if desc { ord.reverse() } else { ord };
                directed.then_with(|| vb.id.cmp(&va.id))
            });
        }

        let total = matched.len();
        let items = matched
            .into_iter()
            .skip(q.offset)
            .take(q.limit)
            .map(|pos| idx.entries[pos].video.clone())
            .collect();
        (items, total)
    }

    pub fn history(&self, limit: usize, offset: usize, reason: &str) -> (Vec<Video>, usize) {
        let Ok(idx) = self.index.read() else {
            return (Vec::new(), 0);
        };
        let mut watched: Vec<usize> = idx
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                e.video.status == "watched"
                    && (reason.is_empty()
                        || e.video.completed_reason.as_deref() == Some(reason))
            })
            .map(|(i, _)| i)
            .collect();

        watched.sort_by(|&a, &b| {
            let ca = idx.entries[a].video.completed_at.as_deref().unwrap_or("");
            let cb = idx.entries[b].video.completed_at.as_deref().unwrap_or("");
            cb.cmp(ca).then_with(|| idx.entries[b].video.id.cmp(&idx.entries[a].video.id))
        });

        let total = watched.len();
        let items = watched
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|pos| idx.entries[pos].video.clone())
            .collect();
        (items, total)
    }

    pub fn by_month(&self) -> Vec<MonthBucket> {
        fn bucket<'a>(
            map: &'a mut BTreeMap<String, MonthBucket>,
            ts: Option<&str>,
        ) -> Option<&'a mut MonthBucket> {
            let month = ts?.get(..7)?.to_string();
            Some(map.entry(month.clone()).or_insert_with(|| MonthBucket {
                month,
                ..Default::default()
            }))
        }
        let Ok(idx) = self.index.read() else {
            return Vec::new();
        };
        let mut map = BTreeMap::new();
        for e in &idx.entries {
            let v = &e.video;
            if let Some(b) = bucket(&mut map, Some(&v.bookmarked_at)) {
                b.saved += 1;
            }
            if v.status == "watched" {
                if let Some(b) = bucket(&mut map, v.completed_at.as_deref()) {
                    b.watched += 1;
                    match v.completed_reason.as_deref() {
                        Some("finished") => b.finished += 1,
                        Some("marked_watched") => b.marked_watched += 1,
                        _ => {}
                    }
                }
            }
            if v.plex_status == "saved" {
                if let Some(b) = bucket(&mut map, v.plex_saved_at.as_deref()) {
                    b.saved_to_plex += 1;
                }
            }
        }
        map.into_values().rev().collect()
    }

    pub fn stats(&self) -> Stats {
        let (counts, plex_counts) = self.counts();
        let total_saved = *counts.get("all").unwrap_or(&0);
        let watched = *counts.get("watched").unwrap_or(&0);
        let in_progress = *counts.get("in_progress").unwrap_or(&0);
        let unread = *counts.get("unread").unwrap_or(&0);
        let saved_to_plex = *plex_counts.get("saved").unwrap_or(&0);
        let completion_rate = if total_saved > 0 {
            round4(watched as f64 / total_saved as f64)
        } else {
            0.0
        };

        let mut finished = 0usize;
        let mut marked_watched = 0usize;
        let mut total_watch = 0.0f64;
        let mut total_dur = 0.0f64;
        let mut rem = 0.0f64;
        let mut in_folder_now = 0usize;
        let mut last_sync_at = None;

        if let Ok(idx) = self.index.read() {
            last_sync_at = idx.last_sync_at.clone();
            for e in &idx.entries {
                let v = &e.video;
                if v.status == "watched" {
                    match v.completed_reason.as_deref() {
                        Some("finished") => finished += 1,
                        Some("marked_watched") => marked_watched += 1,
                        _ => {}
                    }
                } else {
                    let r = v.duration_sec - v.current_time_sec;
                    if r > 0.0 {
                        rem += r;
                    }
                }
                total_watch += if v.completed_reason.as_deref() == Some("finished") {
                    v.max_time_sec.max(v.duration_sec)
                } else {
                    v.max_time_sec
                };
                total_dur += v.duration_sec;
                if v.in_folder {
                    in_folder_now += 1;
                }
            }
        }

        let (recent_watched, _) = self.history(10, 0, "");
        let by_month = self.by_month();

        Stats {
            total_saved,
            watched,
            finished,
            marked_watched,
            in_progress,
            unread,
            completion_rate,
            total_watch_time_sec: round3(total_watch),
            total_duration_sec: round3(total_dur),
            remaining_sec: round3(rem),
            saved_to_plex,
            plex_counts,
            in_folder_now,
            removed_from_folder: total_saved.saturating_sub(in_folder_now),
            last_sync_at,
            recent_watched,
            by_month,
        }
    }

    pub fn save_progress(
        &self,
        id: &str,
        p: &ProgressPatch,
        now: DateTime<Utc>,
    ) -> Result<(Video, bool), StoreError> {
        if p.current_time_sec.is_none() && p.progress.is_none() {
            return Err(StoreError::BadRequest(
                "at least one of current_time_sec or progress is required".into(),
            ));
        }

        let conn = self
            .conn
            .lock()
            .map_err(|_| StoreError::Internal("db lock poisoned".into()))?;

        // Read current state from in-memory index (serialized with DB writes under conn lock)
        let current = {
            let idx = self
                .index
                .read()
                .map_err(|_| StoreError::Internal("index lock poisoned".into()))?;
            let Some(&pos) = idx.by_id.get(id) else {
                return Err(StoreError::NotFound);
            };
            idx.entries[pos].video.clone()
        };

        if let Some(ref incoming) = p.updated_at {
            if let Some(ref stored) = current.last_played_at {
                if stored.as_str() > incoming.as_str() {
                    return Ok((current, false));
                }
            }
        }

        let mut dur = current.duration_sec;
        let mut dur_override: Option<f64> = None;
        if let Some(d) = p.duration_sec {
            if !(d > 0.0 && d <= MAX_MEDIA_SECS) {
                return Err(StoreError::BadRequest(
                    "duration_sec must be > 0 and at most 604800".into(),
                ));
            }
            dur = round3(d);
            dur_override = Some(dur);
        }

        let mut prog = 0.0f64;
        if let Some(mut pr) = p.progress {
            if !pr.is_finite() {
                return Err(StoreError::BadRequest("progress must be within 0..1".into()));
            }
            if pr < 0.0 && pr >= -0.001 {
                pr = 0.0;
            }
            if pr > 1.0 && pr <= 1.001 {
                pr = 1.0;
            }
            if !(0.0..=1.0).contains(&pr) {
                return Err(StoreError::BadRequest("progress must be within 0..1".into()));
            }
            prog = pr;
        }

        let cur = if let Some(mut c) = p.current_time_sec {
            if !(0.0..=MAX_MEDIA_SECS).contains(&c) {
                return Err(StoreError::BadRequest(
                    "current_time_sec must be between 0 and 604800".into(),
                ));
            }
            if dur > 0.0 && c > dur {
                c = dur;
            }
            if p.progress.is_none() {
                prog = if dur > 0.0 { c / dur } else { 0.0 };
            }
            c
        } else {
            prog * dur
        };

        if prog > 1.0 {
            prog = 1.0;
        }
        let cur = round3(cur);
        let prog = round4(prog);

        let mut status = current.status.clone();
        let mut reason = current.completed_reason.clone();
        let mut completed_at = current.completed_at.clone();
        let mut auto_completed = false;

        if status == "unread" && (cur > 0.0 || prog > 0.0) {
            status = "in_progress".to_string();
        }
        if prog >= WATCH_THRESHOLD && status != "watched" {
            status = "watched".to_string();
            reason = Some("finished".to_string());
            completed_at = Some(fmt_time(now));
            auto_completed = true;
        }

        let mut max_t = current.max_time_sec;
        if cur > max_t {
            max_t = cur;
        }
        let max_t = round3(max_t);
        let ts = fmt_time(now);

        {
            let mut stmt = conn.prepare_cached(
                "INSERT INTO video_progress (
                    video_id, current_time_sec, max_time_sec, progress, duration_override,
                    status, completed_reason, completed_at, last_played_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)
                 ON CONFLICT(video_id) DO UPDATE SET
                    current_time_sec = excluded.current_time_sec,
                    max_time_sec = excluded.max_time_sec,
                    progress = excluded.progress,
                    duration_override = COALESCE(excluded.duration_override, video_progress.duration_override),
                    status = excluded.status,
                    completed_reason = excluded.completed_reason,
                    completed_at = excluded.completed_at,
                    last_played_at = excluded.last_played_at,
                    updated_at = excluded.updated_at",
            )?;
            stmt.execute(params![
                id,
                cur,
                max_t,
                prog,
                dur_override,
                status,
                reason,
                completed_at,
                ts,
            ])?;
        }

        let mut idx = self
            .index
            .write()
            .map_err(|_| StoreError::Internal("index lock poisoned".into()))?;
        let Some(&pos) = idx.by_id.get(id) else {
            return Err(StoreError::NotFound);
        };
        let v = &mut idx.entries[pos].video;
        v.current_time_sec = cur;
        v.max_time_sec = max_t;
        v.progress = prog;
        v.duration_sec = dur;
        v.status = status;
        v.completed_reason = reason;
        v.completed_at = completed_at;
        v.last_played_at = Some(ts);
        Ok((v.clone(), auto_completed))
    }

    pub fn mark_watched(
        &self,
        id: &str,
        reason_in: &str,
        now: DateTime<Utc>,
    ) -> Result<Video, StoreError> {
        if !reason_in.is_empty() && reason_in != "marked_watched" && reason_in != "finished" {
            return Err(StoreError::BadRequest(
                "reason must be marked_watched or finished".into(),
            ));
        }
        let conn = self
            .conn
            .lock()
            .map_err(|_| StoreError::Internal("db lock poisoned".into()))?;

        let current = {
            let idx = self
                .index
                .read()
                .map_err(|_| StoreError::Internal("index lock poisoned".into()))?;
            let Some(&pos) = idx.by_id.get(id) else {
                return Err(StoreError::NotFound);
            };
            idx.entries[pos].video.clone()
        };

        if current.status == "watched" {
            return Ok(current);
        }

        let reason = if reason_in.is_empty() {
            if current.progress >= WATCH_THRESHOLD {
                "finished".to_string()
            } else {
                "marked_watched".to_string()
            }
        } else {
            reason_in.to_string()
        };

        let ts = fmt_time(now);

        {
            let mut stmt = conn.prepare_cached(
                "INSERT INTO video_progress (
                    video_id, status, completed_reason, completed_at, updated_at
                 ) VALUES (?1, 'watched', ?2, ?3, ?3)
                 ON CONFLICT(video_id) DO UPDATE SET
                    status = 'watched',
                    completed_reason = excluded.completed_reason,
                    completed_at = excluded.completed_at,
                    updated_at = excluded.updated_at",
            )?;
            stmt.execute(params![id, reason, ts])?;
        }

        let mut idx = self
            .index
            .write()
            .map_err(|_| StoreError::Internal("index lock poisoned".into()))?;
        let Some(&pos) = idx.by_id.get(id) else {
            return Err(StoreError::NotFound);
        };
        let v = &mut idx.entries[pos].video;
        v.status = "watched".to_string();
        v.completed_reason = Some(reason);
        v.completed_at = Some(ts);
        Ok(v.clone())
    }

    pub fn reopen(&self, id: &str, now: DateTime<Utc>) -> Result<Video, StoreError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| StoreError::Internal("db lock poisoned".into()))?;

        let current = {
            let idx = self
                .index
                .read()
                .map_err(|_| StoreError::Internal("index lock poisoned".into()))?;
            let Some(&pos) = idx.by_id.get(id) else {
                return Err(StoreError::NotFound);
            };
            idx.entries[pos].video.clone()
        };

        if current.status != "watched" {
            return Ok(current);
        }

        let next_status = if current.current_time_sec > 0.0 || current.progress > 0.0 {
            "in_progress".to_string()
        } else {
            "unread".to_string()
        };
        let ts = fmt_time(now);

        {
            let mut stmt = conn.prepare_cached(
                "UPDATE video_progress
                 SET status = ?1, completed_reason = NULL, completed_at = NULL, updated_at = ?2
                 WHERE video_id = ?3",
            )?;
            stmt.execute(params![next_status, ts, id])?;
        }

        let mut idx = self
            .index
            .write()
            .map_err(|_| StoreError::Internal("index lock poisoned".into()))?;
        let Some(&pos) = idx.by_id.get(id) else {
            return Err(StoreError::NotFound);
        };
        let v = &mut idx.entries[pos].video;
        v.status = next_status;
        v.completed_reason = None;
        v.completed_at = None;
        Ok(v.clone())
    }

    pub fn mark_plex_queued(&self, id: &str) -> Result<(Video, bool), StoreError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| StoreError::Internal("db lock poisoned".into()))?;
        let current = {
            let idx = self
                .index
                .read()
                .map_err(|_| StoreError::Internal("index lock poisoned".into()))?;
            let Some(&pos) = idx.by_id.get(id) else {
                return Err(StoreError::NotFound);
            };
            idx.entries[pos].video.clone()
        };
        if matches!(
            current.plex_status.as_str(),
            "queued" | "downloading" | "saved"
        ) {
            return Ok((current, false));
        }
        let ts = fmt_time(Utc::now());
        {
            let mut stmt = conn.prepare_cached(
                "INSERT INTO video_progress (video_id, plex_status, plex_error, updated_at)
                 VALUES (?1, 'queued', NULL, ?2)
                 ON CONFLICT(video_id) DO UPDATE SET
                    plex_status = 'queued',
                    plex_error = NULL,
                    updated_at = excluded.updated_at",
            )?;
            stmt.execute(params![id, ts])?;
        }
        let mut idx = self
            .index
            .write()
            .map_err(|_| StoreError::Internal("index lock poisoned".into()))?;
        let Some(&pos) = idx.by_id.get(id) else {
            return Err(StoreError::NotFound);
        };
        let v = &mut idx.entries[pos].video;
        v.plex_status = "queued".to_string();
        v.plex_error = None;
        Ok((v.clone(), true))
    }

    pub fn set_plex_downloading(&self, id: &str) -> Result<(), StoreError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| StoreError::Internal("db lock poisoned".into()))?;
        let ts = fmt_time(Utc::now());
        {
            let mut stmt = conn.prepare_cached(
                "UPDATE video_progress SET plex_status = 'downloading', updated_at = ?1 WHERE video_id = ?2",
            )?;
            stmt.execute(params![ts, id])?;
        }
        let mut idx = self
            .index
            .write()
            .map_err(|_| StoreError::Internal("index lock poisoned".into()))?;
        if let Some(&pos) = idx.by_id.get(id) {
            idx.entries[pos].video.plex_status = "downloading".to_string();
        }
        Ok(())
    }

    pub fn set_plex_saved(&self, id: &str, path: &str, bytes: i64) -> Result<(), StoreError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| StoreError::Internal("db lock poisoned".into()))?;
        let ts = fmt_time(Utc::now());
        {
            let mut stmt = conn.prepare_cached(
                "UPDATE video_progress
                 SET plex_status = 'saved', plex_path = ?1, plex_error = NULL,
                     plex_saved_at = ?2, plex_bytes = ?3, updated_at = ?2
                 WHERE video_id = ?4",
            )?;
            stmt.execute(params![path, ts, bytes, id])?;
        }
        let mut idx = self
            .index
            .write()
            .map_err(|_| StoreError::Internal("index lock poisoned".into()))?;
        if let Some(&pos) = idx.by_id.get(id) {
            let v = &mut idx.entries[pos].video;
            v.plex_status = "saved".to_string();
            v.plex_path = Some(path.to_string());
            v.plex_error = None;
            v.plex_saved_at = Some(ts);
            v.plex_bytes = Some(bytes);
        }
        Ok(())
    }

    pub fn set_plex_failed(&self, id: &str, err_msg: &str) -> Result<(), StoreError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| StoreError::Internal("db lock poisoned".into()))?;
        let ts = fmt_time(Utc::now());
        {
            let mut stmt = conn.prepare_cached(
                "UPDATE video_progress
                 SET plex_status = 'failed', plex_error = ?1, updated_at = ?2
                 WHERE video_id = ?3",
            )?;
            stmt.execute(params![err_msg, ts, id])?;
        }
        let mut idx = self
            .index
            .write()
            .map_err(|_| StoreError::Internal("index lock poisoned".into()))?;
        if let Some(&pos) = idx.by_id.get(id) {
            let v = &mut idx.entries[pos].video;
            v.plex_status = "failed".to_string();
            v.plex_error = Some(err_msg.to_string());
        }
        Ok(())
    }

    pub fn pending_archive_ids(&self) -> Result<Vec<String>, StoreError> {
        let idx = self
            .index
            .read()
            .map_err(|_| StoreError::Internal("index lock poisoned".into()))?;
        Ok(idx
            .entries
            .iter()
            .filter(|e| {
                matches!(e.video.plex_status.as_str(), "queued" | "downloading")
            })
            .map(|e| e.video.id.clone())
            .collect())
    }

    pub fn x_tokens(&self, origin: &str) -> Option<(String, String)> {
        if origin.is_empty() {
            return None;
        }
        let conn = self.conn.lock().ok()?;
        let stored_origin: Option<String> = conn
            .query_row("SELECT value FROM meta WHERE key = 'x_token_origin'", [], |r| r.get(0))
            .optional()
            .ok()?;
        if stored_origin.as_deref() != Some(origin) {
            return None;
        }
        let access: String = conn
            .query_row("SELECT value FROM meta WHERE key = 'x_access_token'", [], |r| r.get(0))
            .optional()
            .ok()??;
        let refresh: String = conn
            .query_row("SELECT value FROM meta WHERE key = 'x_refresh_token'", [], |r| r.get(0))
            .optional()
            .ok()??;
        if access.is_empty() {
            return None;
        }
        Some((access, refresh))
    }

    pub fn save_x_tokens(&self, origin: &str, access: &str, refresh: &str) -> Result<(), String> {
        let mut conn = self.conn.lock().map_err(|_| "db lock poisoned".to_string())?;
        // synchronous=NORMAL does not fsync WAL commits; a rotated refresh token must be durable.
        conn.execute_batch("PRAGMA synchronous = FULL;")
            .map_err(|e| format!("pragma: {e}"))?;
        let saved = Self::write_x_tokens(&mut conn, origin, access, refresh);
        let _ = conn.execute_batch("PRAGMA synchronous = NORMAL;");
        saved
    }

    fn write_x_tokens(
        conn: &mut Connection,
        origin: &str,
        access: &str,
        refresh: &str,
    ) -> Result<(), String> {
        let tx = conn.transaction().map_err(|e| format!("begin tx: {e}"))?;
        for (k, v) in [
            ("x_token_origin", origin),
            ("x_access_token", access),
            ("x_refresh_token", refresh),
        ] {
            tx.execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![k, v],
            )
            .map_err(|e| format!("save meta {k}: {e}"))?;
        }
        tx.commit().map_err(|e| format!("commit tokens: {e}"))
    }

    pub fn with_conn<F, R>(&self, f: F) -> Result<R, String>
    where
        F: FnOnce(&mut Connection) -> Result<R, String>,
    {
        let mut conn = self.conn.lock().map_err(|_| "db lock poisoned".to_string())?;
        f(&mut conn)
    }
}
