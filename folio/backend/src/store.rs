use crate::models::{
    ArticleDetailView, ArticleSummary, DONE_THRESHOLD, ListQuery, MonthBucket, ProgressPatch,
    StatusCounts, fmt_time,
};
use bytes::Bytes;
use chrono::{DateTime, Utc};
use fs2::FileExt;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::fs::{File, OpenOptions};
use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS articles (
  id TEXT PRIMARY KEY,
  title TEXT NOT NULL DEFAULT '',
  author_name TEXT NOT NULL DEFAULT '',
  author_handle TEXT NOT NULL DEFAULT '',
  published_at TEXT NOT NULL,
  bookmarked_at TEXT NOT NULL,
  bookmarked_at_estimated INTEGER NOT NULL DEFAULT 1,
  folder_rank INTEGER NOT NULL DEFAULT 0,
  word_count INTEGER NOT NULL DEFAULT 0,
  read_time_min INTEGER NOT NULL DEFAULT 1,
  needs_summary_popup INTEGER NOT NULL DEFAULT 0,
  short_summary TEXT,
  preview TEXT NOT NULL DEFAULT '',
  scroll_progress REAL NOT NULL DEFAULT 0,
  scroll_y INTEGER NOT NULL DEFAULT 0,
  paragraph_index INTEGER NOT NULL DEFAULT 0,
  status TEXT NOT NULL DEFAULT 'unread',
  completed_reason TEXT,
  completed_at TEXT,
  last_read_at TEXT,
  source_url TEXT NOT NULL DEFAULT '',
  external_url TEXT,
  content_type TEXT NOT NULL DEFAULT 'post',
  lang TEXT NOT NULL DEFAULT '',
  body_text TEXT NOT NULL DEFAULT '',
  blocks_json TEXT NOT NULL DEFAULT '[]',
  links_json TEXT NOT NULL DEFAULT '[]',
  quoted_json TEXT,
  media_json TEXT NOT NULL DEFAULT '[]',
  content_hash TEXT NOT NULL DEFAULT '',
  in_folder INTEGER NOT NULL DEFAULT 1,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_articles_published ON articles(published_at DESC);
CREATE INDEX IF NOT EXISTS idx_articles_status ON articles(status);
CREATE TABLE IF NOT EXISTS article_progress (
  id TEXT PRIMARY KEY,
  scroll_progress REAL NOT NULL DEFAULT 0,
  scroll_y INTEGER NOT NULL DEFAULT 0,
  paragraph_index INTEGER NOT NULL DEFAULT 0,
  status TEXT NOT NULL DEFAULT 'unread',
  completed_reason TEXT,
  completed_at TEXT,
  last_read_at TEXT,
  updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS unavailable (
  id TEXT PRIMARY KEY,
  reason TEXT NOT NULL,
  seen_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS meta (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
);
"#;

// P1-5 fix: use CASE WHEN p.id IS NULL so explicit NULLs written by reopen()
// in article_progress do not fall back to stale columns in articles on migrated DBs.
const SQL_LOAD_ALL: &str = r#"
SELECT a.id, a.title, a.author_name, a.author_handle, a.published_at, a.bookmarked_at,
  a.bookmarked_at_estimated, a.folder_rank, a.word_count, a.read_time_min,
  a.needs_summary_popup, a.short_summary, a.preview,
  CASE WHEN p.id IS NULL THEN a.scroll_progress ELSE p.scroll_progress END,
  CASE WHEN p.id IS NULL THEN a.scroll_y ELSE p.scroll_y END,
  CASE WHEN p.id IS NULL THEN a.paragraph_index ELSE p.paragraph_index END,
  CASE WHEN p.id IS NULL THEN a.status ELSE p.status END,
  CASE WHEN p.id IS NULL THEN a.completed_reason ELSE p.completed_reason END,
  CASE WHEN p.id IS NULL THEN a.completed_at ELSE p.completed_at END,
  CASE WHEN p.id IS NULL THEN a.last_read_at ELSE p.last_read_at END,
  a.source_url, a.external_url, a.content_type, a.lang, a.body_text,
  a.blocks_json, a.links_json, a.quoted_json, a.media_json, a.content_hash, a.in_folder,
  COALESCE(p.pinned, 0), COALESCE(p.dismissed, 0), p.snoozed_until
FROM articles a
LEFT JOIN article_progress p ON p.id = a.id
ORDER BY a.published_at DESC, a.folder_rank ASC, a.id DESC
"#;

const SQL_UPSERT_PROGRESS: &str = r#"
INSERT INTO article_progress (
  id, scroll_progress, scroll_y, paragraph_index, status,
  completed_reason, completed_at, last_read_at, updated_at
) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
ON CONFLICT(id) DO UPDATE SET
  scroll_progress = excluded.scroll_progress,
  scroll_y = excluded.scroll_y,
  paragraph_index = excluded.paragraph_index,
  status = excluded.status,
  completed_reason = excluded.completed_reason,
  completed_at = excluded.completed_at,
  last_read_at = excluded.last_read_at,
  updated_at = excluded.updated_at
"#;

#[derive(Clone)]
pub struct CachedEntry {
    pub summary: ArticleSummary,
    pub folder_rank: i64,
    pub lang: String,
    pub body_text: String,
    pub blocks_json: String,
    pub links_json: String,
    pub quoted_json: Option<String>,
    pub media_json: String,
    pub paragraph_count: usize,
    pub last_read_at: Option<String>,
    pub content_hash: String,
    pub search_blob: String,
    pub summary_json: Arc<str>,
    pub detail_json: Bytes,
}

struct MemIndex {
    entries: Vec<CachedEntry>,
    by_id: HashMap<String, usize>,
    counts: StatusCounts,
    last_sync_at: Option<String>,
    default_list_json: Bytes,
    stats_json: Bytes,
}

impl MemIndex {
    fn new() -> Self {
        let mut idx = Self {
            entries: Vec::new(),
            by_id: HashMap::new(),
            counts: StatusCounts {
                unread: 0,
                reading: 0,
                done: 0,
                all: 0,
            },
            last_sync_at: None,
            default_list_json: Bytes::new(),
            stats_json: Bytes::new(),
        };
        idx.rebuild_aggregates();
        idx
    }

    fn rebuild_all(&mut self) {
        self.entries.sort_by(|a, b| {
            b.summary
                .published_at
                .cmp(&a.summary.published_at)
                .then_with(|| a.folder_rank.cmp(&b.folder_rank))
                .then_with(|| b.summary.id.cmp(&a.summary.id))
        });
        self.by_id.clear();
        self.by_id.reserve(self.entries.len());
        for (i, e) in self.entries.iter().enumerate() {
            self.by_id.insert(e.summary.id.clone(), i);
        }
        for i in 0..self.entries.len() {
            let prev_id = if i > 0 {
                Some(self.entries[i - 1].summary.id.clone())
            } else {
                None
            };
            let next_id = if i + 1 < self.entries.len() {
                Some(self.entries[i + 1].summary.id.clone())
            } else {
                None
            };
            reencode_entry(&mut self.entries[i], prev_id.as_deref(), next_id.as_deref());
        }
        self.rebuild_aggregates();
    }

    fn refresh_entry_at(&mut self, i: usize) {
        let prev_id = if i > 0 {
            Some(self.entries[i - 1].summary.id.clone())
        } else {
            None
        };
        let next_id = if i + 1 < self.entries.len() {
            Some(self.entries[i + 1].summary.id.clone())
        } else {
            None
        };
        reencode_entry(&mut self.entries[i], prev_id.as_deref(), next_id.as_deref());
        self.rebuild_aggregates();
    }

    fn rebuild_aggregates(&mut self) {
        let mut unread = 0usize;
        let mut reading = 0usize;
        let mut done = 0usize;
        let mut finished = 0usize;
        let mut marked_done = 0usize;
        let mut in_folder_now = 0usize;
        let mut removed_from_folder = 0usize;
        let mut words_completed = 0i64;
        let mut words_remaining = 0i64;
        let mut by_content_type: BTreeMap<String, usize> = BTreeMap::new();
        let mut by_month_map: BTreeMap<String, MonthBucket> = BTreeMap::new();

        for e in &self.entries {
            match e.summary.status.as_str() {
                "done" => {
                    done += 1;
                    words_completed += e.summary.word_count;
                    if e.summary.completed_reason.as_deref() == Some("finished") {
                        finished += 1;
                    } else {
                        marked_done += 1;
                    }
                }
                "reading" => {
                    reading += 1;
                    words_remaining += e.summary.word_count;
                }
                _ => {
                    unread += 1;
                    words_remaining += e.summary.word_count;
                }
            }
            if e.summary.in_folder {
                in_folder_now += 1;
            } else {
                removed_from_folder += 1;
            }
            *by_content_type
                .entry(e.summary.content_type.clone())
                .or_insert(0) += 1;

            if e.summary.bookmarked_at.len() >= 7 {
                let m = &e.summary.bookmarked_at[..7];
                let bucket = by_month_map.entry(m.to_string()).or_insert_with(|| MonthBucket {
                    month: m.to_string(),
                    saved: 0,
                    completed: 0,
                    finished: 0,
                    marked_done: 0,
                });
                bucket.saved += 1;
            }
            if e.summary.status == "done" {
                if let Some(ca) = &e.summary.completed_at {
                    if ca.len() >= 7 {
                        let m = &ca[..7];
                        let bucket =
                            by_month_map.entry(m.to_string()).or_insert_with(|| MonthBucket {
                                month: m.to_string(),
                                saved: 0,
                                completed: 0,
                                finished: 0,
                                marked_done: 0,
                            });
                        bucket.completed += 1;
                        if e.summary.completed_reason.as_deref() == Some("finished") {
                            bucket.finished += 1;
                        } else {
                            bucket.marked_done += 1;
                        }
                    }
                }
            }
        }

        let total = self.entries.len();
        self.counts = StatusCounts {
            unread,
            reading,
            done,
            all: total,
        };

        let default_slice = &self.entries[..total.min(500)];
        let mut buf = String::with_capacity(256 + default_slice.len() * 512);
        buf.push_str(r#"{"items":["#);
        for (idx, e) in default_slice.iter().enumerate() {
            if idx > 0 {
                buf.push(',');
            }
            buf.push_str(&e.summary_json);
        }
        buf.push_str(r#"],"total":"#);
        buf.push_str(&total.to_string());
        buf.push_str(
            r#","limit":500,"offset":0,"sort":"published_at","order":"desc","status":"all","counts":{"unread":"#,
        );
        buf.push_str(&unread.to_string());
        buf.push_str(r#","reading":"#);
        buf.push_str(&reading.to_string());
        buf.push_str(r#","done":"#);
        buf.push_str(&done.to_string());
        buf.push_str(r#","all":"#);
        buf.push_str(&total.to_string());
        buf.push_str("}}");
        self.default_list_json = Bytes::from(buf);

        let completion_rate = if total > 0 {
            (((done as f64) / (total as f64)) * 10000.0).round() / 10000.0
        } else {
            0.0
        };
        let read_minutes_remaining = if words_remaining > 0 {
            ((words_remaining as f64) / 238.0).ceil() as i64
        } else {
            0
        };
        let mut recent_done: Vec<&CachedEntry> = self
            .entries
            .iter()
            .filter(|e| e.summary.status == "done")
            .collect();
        recent_done.sort_by(|a, b| {
            b.summary
                .completed_at
                .as_deref()
                .unwrap_or("")
                .cmp(a.summary.completed_at.as_deref().unwrap_or(""))
                .then_with(|| b.summary.id.cmp(&a.summary.id))
        });
        recent_done.truncate(10);

        let by_month: Vec<MonthBucket> = by_month_map.into_values().collect();
        let mut sbuf = String::with_capacity(1024 + recent_done.len() * 512);
        sbuf.push_str(r#"{"total_saved":"#);
        sbuf.push_str(&total.to_string());
        sbuf.push_str(r#","completed":"#);
        sbuf.push_str(&done.to_string());
        sbuf.push_str(r#","finished":"#);
        sbuf.push_str(&finished.to_string());
        sbuf.push_str(r#","marked_done":"#);
        sbuf.push_str(&marked_done.to_string());
        sbuf.push_str(r#","reading":"#);
        sbuf.push_str(&reading.to_string());
        sbuf.push_str(r#","unread":"#);
        sbuf.push_str(&unread.to_string());
        sbuf.push_str(r#","completion_rate":"#);
        sbuf.push_str(&serde_json::to_string(&completion_rate).unwrap_or_else(|_| "0".into()));
        sbuf.push_str(r#","in_folder_now":"#);
        sbuf.push_str(&in_folder_now.to_string());
        sbuf.push_str(r#","removed_from_folder":"#);
        sbuf.push_str(&removed_from_folder.to_string());
        sbuf.push_str(r#","words_completed":"#);
        sbuf.push_str(&words_completed.to_string());
        sbuf.push_str(r#","words_remaining":"#);
        sbuf.push_str(&words_remaining.to_string());
        sbuf.push_str(r#","read_minutes_remaining":"#);
        sbuf.push_str(&read_minutes_remaining.to_string());
        sbuf.push_str(r#","by_content_type":"#);
        sbuf.push_str(&serde_json::to_string(&by_content_type).unwrap_or_else(|_| "{}".into()));
        sbuf.push_str(r#","last_sync_at":"#);
        sbuf.push_str(&serde_json::to_string(&self.last_sync_at).unwrap_or_else(|_| "null".into()));
        sbuf.push_str(r#","recent_completed":["#);
        for (idx, e) in recent_done.iter().enumerate() {
            if idx > 0 {
                sbuf.push(',');
            }
            sbuf.push_str(&e.summary_json);
        }
        sbuf.push_str(r#"],"by_month":"#);
        sbuf.push_str(&serde_json::to_string(&by_month).unwrap_or_else(|_| "[]".into()));
        sbuf.push('}');
        self.stats_json = Bytes::from(sbuf);
    }

    fn by_month(&self) -> Vec<MonthBucket> {
        let mut by_month_map: BTreeMap<String, MonthBucket> = BTreeMap::new();
        for e in &self.entries {
            if e.summary.bookmarked_at.len() >= 7 {
                let m = &e.summary.bookmarked_at[..7];
                let bucket = by_month_map.entry(m.to_string()).or_insert_with(|| MonthBucket {
                    month: m.to_string(),
                    saved: 0,
                    completed: 0,
                    finished: 0,
                    marked_done: 0,
                });
                bucket.saved += 1;
            }
            if e.summary.status == "done" {
                if let Some(ca) = &e.summary.completed_at {
                    if ca.len() >= 7 {
                        let m = &ca[..7];
                        let bucket =
                            by_month_map.entry(m.to_string()).or_insert_with(|| MonthBucket {
                                month: m.to_string(),
                                saved: 0,
                                completed: 0,
                                finished: 0,
                                marked_done: 0,
                            });
                        bucket.completed += 1;
                        if e.summary.completed_reason.as_deref() == Some("finished") {
                            bucket.finished += 1;
                        } else {
                            bucket.marked_done += 1;
                        }
                    }
                }
            }
        }
        by_month_map.into_values().collect()
    }
}

fn reencode_entry(e: &mut CachedEntry, prev_id: Option<&str>, next_id: Option<&str>) {
    let summary_str = serde_json::to_string(&e.summary).expect("serialize summary");
    e.summary_json = Arc::from(summary_str);

    let blocks_raw = RawValue::from_string(e.blocks_json.clone())
        .unwrap_or_else(|_| RawValue::from_string("[]".to_string()).unwrap());
    let links_raw = RawValue::from_string(e.links_json.clone())
        .unwrap_or_else(|_| RawValue::from_string("[]".to_string()).unwrap());
    let media_raw = RawValue::from_string(e.media_json.clone())
        .unwrap_or_else(|_| RawValue::from_string("[]".to_string()).unwrap());
    let quoted_raw = e
        .quoted_json
        .as_ref()
        .filter(|s| !s.is_empty())
        .and_then(|s| RawValue::from_string(s.clone()).ok());

    let detail = ArticleDetailView {
        summary: &e.summary,
        lang: &e.lang,
        body_text: &e.body_text,
        blocks: &blocks_raw,
        links: &links_raw,
        quoted_post: quoted_raw.as_deref(),
        media: &media_raw,
        paragraph_count: e.paragraph_count,
        last_read_at: e.last_read_at.as_deref(),
        prev_id,
        next_id,
    };
    let detail_bytes = serde_json::to_vec(&detail).expect("serialize detail");
    e.detail_json = Bytes::from(detail_bytes);
}

fn snooze_active(until: &Option<String>) -> bool {
    let Some(u) = until.as_deref() else {
        return false;
    };
    u > fmt_time(Utc::now()).as_str()
}

pub struct Store {
    conn: Mutex<Connection>,
    index: RwLock<MemIndex>,
    is_memory: bool,
    // P1-8: holds exclusive advisory flock on {db_path}.lock for process lifetime
    _lock_file: Option<File>,
}

impl Store {
    pub fn open(path: &str) -> Result<Self, String> {
        let is_memory = path == ":memory:";
        let mut lock_file = None;
        if !is_memory {
            let db_p = Path::new(path);
            if let Some(parent) = db_p.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| format!("create db dir: {e}"))?;
                }
            }
            // P1-8: enforce single process owner per database file
            let lock_path = format!("{path}.lock");
            let lf = OpenOptions::new()
                .create(true)
                .read(true)
                .write(true)
                .open(&lock_path)
                .map_err(|e| format!("open db lock {lock_path}: {e}"))?;
            lf.try_lock_exclusive()
                .map_err(|e| format!("database {path} is already locked by another process: {e}"))?;
            lock_file = Some(lf);

            // P1-7: create or tighten database file to mode 0600 before SQLite opens it
            #[cfg(unix)]
            {
                use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
                let _ = OpenOptions::new()
                    .create(true)
                    .write(true)
                    .mode(0o600)
                    .open(db_p)
                    .map_err(|e| format!("prepare db file mode 0600: {e}"))?;
                let _ = std::fs::set_permissions(db_p, std::fs::Permissions::from_mode(0o600));
                for suffix in ["-wal", "-shm"] {
                    let side = format!("{path}{suffix}");
                    if Path::new(&side).exists() {
                        let _ = std::fs::set_permissions(&side, std::fs::Permissions::from_mode(0o600));
                    }
                }
                let _ = std::fs::set_permissions(&lock_path, std::fs::Permissions::from_mode(0o600));
            }
        }

        let conn = if is_memory {
            Connection::open_in_memory()
        } else {
            Connection::open(path)
        }
        .map_err(|e| format!("open sqlite: {e}"))?;

        // P1-1: lower busy_timeout to 1000ms so stalled external locks fail fast
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 1000;
             PRAGMA foreign_keys = ON;
             PRAGMA temp_store = MEMORY;
             PRAGMA cache_size = -8000;
             PRAGMA mmap_size = 67108864;",
        )
        .map_err(|e| format!("pragmas: {e}"))?;

        conn.execute_batch(SCHEMA_SQL)
            .map_err(|e| format!("schema: {e}"))?;
        for sql in [
            "ALTER TABLE article_progress ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE article_progress ADD COLUMN dismissed INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE article_progress ADD COLUMN snoozed_until TEXT",
        ] {
            let _ = conn.execute(sql, []);
        }

        let store = Self {
            conn: Mutex::new(conn),
            index: RwLock::new(MemIndex::new()),
            is_memory,
            _lock_file: lock_file,
        };
        store.reload_index()?;
        #[cfg(unix)]
        if !is_memory {
            store.restrict_sidecars(path);
        }
        Ok(store)
    }

    fn restrict_sidecars(&self, path: &str) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for suffix in ["", "-wal", "-shm"] {
                let f = format!("{path}{suffix}");
                if Path::new(&f).exists() {
                    let _ = std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600));
                }
            }
        }
        let _ = path;
    }

    pub fn reload_index(&self) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|_| "db lock poisoned".to_string())?;
        self.reload_index_locked(&conn)
    }

    pub(crate) fn reload_index_locked(&self, conn: &Connection) -> Result<(), String> {
        let mut stmt = conn
            .prepare_cached(SQL_LOAD_ALL)
            .map_err(|e| format!("prepare load: {e}"))?;
        let rows = stmt
            .query_map([], |r| {
                let id: String = r.get(0)?;
                let title: String = r.get(1)?;
                let author_name: String = r.get(2)?;
                let author_handle: String = r.get(3)?;
                let published_at: String = r.get(4)?;
                let bookmarked_at: String = r.get(5)?;
                let est: i64 = r.get(6)?;
                let folder_rank: i64 = r.get(7)?;
                let word_count: i64 = r.get(8)?;
                let read_time_min: i64 = r.get(9)?;
                let needs: i64 = r.get(10)?;
                let short_summary: Option<String> = r.get(11)?;
                let preview: String = r.get(12)?;
                let scroll_progress: f64 = r.get(13)?;
                let scroll_y: i64 = r.get(14)?;
                let paragraph_index: i64 = r.get(15)?;
                let status: String = r.get(16)?;
                let completed_reason: Option<String> = r.get(17)?;
                let completed_at: Option<String> = r.get(18)?;
                let last_read_at: Option<String> = r.get(19)?;
                let source_url: String = r.get(20)?;
                let external_url: Option<String> = r.get(21)?;
                let content_type: String = r.get(22)?;
                let lang: String = r.get(23)?;
                let body_text: String = r.get(24)?;
                let blocks_json: String = r.get(25)?;
                let links_json: String = r.get(26)?;
                let quoted_json: Option<String> = r.get(27)?;
                let media_json: String = r.get(28)?;
                let content_hash: String = r.get(29)?;
                let in_folder: i64 = r.get(30)?;
                let pinned: i64 = r.get(31)?;
                let dismissed: i64 = r.get(32)?;
                let snoozed_until: Option<String> = r.get(33)?;

                let paragraph_count = blocks_json.matches(r#""type":"#).count();
                let search_blob = format!(
                    "{}\n{}\n{}\n{}",
                    title.to_lowercase(),
                    author_name.to_lowercase(),
                    author_handle.to_lowercase(),
                    body_text.to_lowercase()
                );

                Ok(CachedEntry {
                    summary: ArticleSummary {
                        id,
                        title,
                        author_name,
                        author_handle,
                        published_at,
                        bookmarked_at,
                        bookmarked_at_estimated: est == 1,
                        word_count,
                        read_time_min,
                        needs_summary_popup: needs == 1,
                        short_summary,
                        scroll_progress,
                        scroll_y,
                        paragraph_index,
                        status,
                        completed_reason,
                        completed_at,
                        source_url,
                        external_url,
                        content_type,
                        preview,
                        in_folder: in_folder == 1,
                        last_read_at: last_read_at.clone(),
                        pinned: pinned == 1,
                        dismissed: dismissed == 1,
                        snoozed_until,
                    },
                    folder_rank,
                    lang,
                    body_text,
                    blocks_json,
                    links_json,
                    quoted_json,
                    media_json,
                    paragraph_count,
                    last_read_at,
                    content_hash,
                    search_blob,
                    summary_json: Arc::from(""),
                    detail_json: Bytes::new(),
                })
            })
            .map_err(|e| format!("query load: {e}"))?;

        let mut entries = Vec::new();
        for row in rows {
            entries.push(row.map_err(|e| format!("scan row: {e}"))?);
        }

        let last_sync_at: Option<String> = conn
            .query_row("SELECT value FROM meta WHERE key = 'last_sync_at'", [], |r| {
                r.get(0)
            })
            .optional()
            .map_err(|e| format!("meta last_sync_at: {e}"))?;

        let mut idx = self
            .index
            .write()
            .map_err(|_| "index lock poisoned".to_string())?;
        idx.entries = entries;
        idx.last_sync_at = last_sync_at;
        idx.rebuild_all();
        Ok(())
    }

    pub fn count(&self) -> Result<usize, String> {
        let idx = self
            .index
            .read()
            .map_err(|_| "index lock poisoned".to_string())?;
        Ok(idx.entries.len())
    }

    pub fn known_hashes(&self) -> Result<HashMap<String, String>, String> {
        let idx = self
            .index
            .read()
            .map_err(|_| "index lock poisoned".to_string())?;
        let mut map = HashMap::with_capacity(idx.entries.len());
        for e in &idx.entries {
            map.insert(e.summary.id.clone(), e.content_hash.clone());
        }
        Ok(map)
    }

    pub fn list_json(&self, q: &ListQuery) -> Result<Bytes, String> {
        let idx = self
            .index
            .read()
            .map_err(|_| "index lock poisoned".to_string())?;

        if (q.status.is_empty() || q.status == "all")
            && q.sort == "published_at"
            && q.order == "desc"
            && q.limit == 500
            && q.offset == 0
            && q.content_type.is_empty()
            && q.q.is_empty()
        {
            return Ok(idx.default_list_json.clone());
        }

        let needle = if q.q.is_empty() {
            None
        } else {
            Some(q.q.to_lowercase())
        };

        let mut filtered: Vec<&CachedEntry> = idx
            .entries
            .iter()
            .filter(|e| {
                let st_ok = match q.status.as_str() {
                    "" | "all" => true,
                    "open" => e.summary.status == "unread" || e.summary.status == "reading",
                    "hidden" => e.summary.dismissed || snooze_active(&e.summary.snoozed_until),
                    other => e.summary.status == other,
                };
                if !st_ok {
                    return false;
                }
                if !q.content_type.is_empty() && e.summary.content_type != q.content_type {
                    return false;
                }
                if let Some(ref n) = needle {
                    if !e.search_blob.contains(n.as_str()) {
                        return false;
                    }
                }
                true
            })
            .collect();

        let asc = q.order == "asc";
        if q.sort == "published_at" && !asc {
            // Already sorted
        } else if q.sort == "published_at" && asc {
            filtered.reverse();
        } else {
            filtered.sort_by(|a, b| {
                let primary = match q.sort.as_str() {
                    "bookmarked_at" => a.summary.bookmarked_at.cmp(&b.summary.bookmarked_at),
                    "title" => a
                        .summary
                        .title
                        .to_lowercase()
                        .cmp(&b.summary.title.to_lowercase()),
                    "read_time_min" => a.summary.read_time_min.cmp(&b.summary.read_time_min),
                    "progress" => a
                        .summary
                        .scroll_progress
                        .total_cmp(&b.summary.scroll_progress),
                    _ => a.summary.published_at.cmp(&b.summary.published_at),
                };
                if asc {
                    primary
                        .then_with(|| b.folder_rank.cmp(&a.folder_rank))
                        .then_with(|| a.summary.id.cmp(&b.summary.id))
                } else {
                    primary
                        .reverse()
                        .then_with(|| a.folder_rank.cmp(&b.folder_rank))
                        .then_with(|| b.summary.id.cmp(&a.summary.id))
                }
            });
        }

        let total = filtered.len();
        let start = q.offset.min(total);
        let end = (start.saturating_add(q.limit)).min(total);
        let page = &filtered[start..end];

        let st = if q.status.is_empty() {
            "all"
        } else {
            q.status.as_str()
        };

        let mut buf = String::with_capacity(256 + page.len() * 512);
        buf.push_str(r#"{"items":["#);
        for (i, e) in page.iter().enumerate() {
            if i > 0 {
                buf.push(',');
            }
            buf.push_str(&e.summary_json);
        }
        buf.push_str(r#"],"total":"#);
        buf.push_str(&total.to_string());
        buf.push_str(r#","limit":"#);
        buf.push_str(&q.limit.to_string());
        buf.push_str(r#","offset":"#);
        buf.push_str(&q.offset.to_string());
        buf.push_str(r#","sort":"#);
        buf.push_str(
            &serde_json::to_string(&q.sort).unwrap_or_else(|_| r#""published_at""#.into()),
        );
        buf.push_str(r#","order":"#);
        buf.push_str(&serde_json::to_string(&q.order).unwrap_or_else(|_| r#""desc""#.into()));
        buf.push_str(r#","status":"#);
        buf.push_str(&serde_json::to_string(st).unwrap_or_else(|_| r#""all""#.into()));
        buf.push_str(r#","counts":{"unread":"#);
        buf.push_str(&idx.counts.unread.to_string());
        buf.push_str(r#","reading":"#);
        buf.push_str(&idx.counts.reading.to_string());
        buf.push_str(r#","done":"#);
        buf.push_str(&idx.counts.done.to_string());
        buf.push_str(r#","all":"#);
        buf.push_str(&idx.counts.all.to_string());
        buf.push_str("}}");
        Ok(Bytes::from(buf))
    }

    pub fn get_detail_json(&self, id: &str) -> Result<Option<Bytes>, String> {
        let idx = self
            .index
            .read()
            .map_err(|_| "index lock poisoned".to_string())?;
        Ok(idx.by_id.get(id).map(|&i| idx.entries[i].detail_json.clone()))
    }

    pub fn stats_json(&self) -> Result<Bytes, String> {
        let idx = self
            .index
            .read()
            .map_err(|_| "index lock poisoned".to_string())?;
        Ok(idx.stats_json.clone())
    }

    pub fn history_json(&self, limit: usize, offset: usize, reason: &str) -> Result<Bytes, String> {
        let idx = self
            .index
            .read()
            .map_err(|_| "index lock poisoned".to_string())?;
        let mut done: Vec<&CachedEntry> = idx
            .entries
            .iter()
            .filter(|e| {
                e.summary.status == "done"
                    && (reason.is_empty() || e.summary.completed_reason.as_deref() == Some(reason))
            })
            .collect();
        done.sort_by(|a, b| {
            b.summary
                .completed_at
                .as_deref()
                .unwrap_or("")
                .cmp(a.summary.completed_at.as_deref().unwrap_or(""))
                .then_with(|| b.summary.id.cmp(&a.summary.id))
        });
        let total = done.len();
        let start = offset.min(total);
        let end = (start.saturating_add(limit)).min(total);
        let page = &done[start..end];
        let bm = idx.by_month();

        let mut buf = String::with_capacity(256 + page.len() * 512);
        buf.push_str(r#"{"items":["#);
        for (i, e) in page.iter().enumerate() {
            if i > 0 {
                buf.push(',');
            }
            buf.push_str(&e.summary_json);
        }
        buf.push_str(r#"],"total":"#);
        buf.push_str(&total.to_string());
        buf.push_str(r#","limit":"#);
        buf.push_str(&limit.to_string());
        buf.push_str(r#","offset":"#);
        buf.push_str(&offset.to_string());
        buf.push_str(r#","by_month":"#);
        buf.push_str(&serde_json::to_string(&bm).unwrap_or_else(|_| "[]".into()));
        buf.push('}');
        Ok(Bytes::from(buf))
    }

    // P1-1 fix: hold conn mutex (which serializes all writers) without holding index.write()
    // during SQLite I/O; take index.write() only for the microsecond in-memory publish.
    pub fn save_progress(
        &self,
        id: &str,
        p: ProgressPatch,
        now: DateTime<Utc>,
    ) -> Result<Option<(ArticleSummary, bool)>, String> {
        let conn = self.conn.lock().map_err(|_| "db lock poisoned".to_string())?;
        let (pos, cur_summary) = {
            let snap = self
                .index
                .read()
                .map_err(|_| "index lock poisoned".to_string())?;
            let Some(&pos) = snap.by_id.get(id) else {
                return Ok(None);
            };
            (pos, snap.entries[pos].summary.clone())
        };

        if let Some(ref incoming) = p.updated_at {
            if let Some(ref stored) = cur_summary.last_read_at {
                if stored.as_str() > incoming.as_str() {
                    return Ok(Some((cur_summary, false)));
                }
            }
        }

        let before = cur_summary.scroll_progress;
        let new_prog = p.scroll_progress.unwrap_or(before);
        let new_y = p.scroll_y.unwrap_or(cur_summary.scroll_y);
        let new_para = p.paragraph_index.unwrap_or(cur_summary.paragraph_index);
        let ts = fmt_time(now);

        let mut new_status = cur_summary.status.clone();
        let mut new_reason = cur_summary.completed_reason.clone();
        let mut new_completed_at = cur_summary.completed_at.clone();
        let mut auto = false;

        if cur_summary.status != "done" {
            if before < DONE_THRESHOLD && new_prog >= DONE_THRESHOLD {
                new_status = "done".to_string();
                new_reason = Some("finished".to_string());
                new_completed_at = Some(ts.clone());
                auto = true;
            } else if new_prog > 0.0
                || p.scroll_y.is_some_and(|v| v > 0)
                || p.paragraph_index.is_some_and(|v| v > 0)
            {
                new_status = "reading".to_string();
            }
        }

        {
            let mut stmt = conn
                .prepare_cached(SQL_UPSERT_PROGRESS)
                .map_err(|e| format!("prepare progress: {e}"))?;
            stmt.execute(params![
                id,
                new_prog,
                new_y,
                new_para,
                new_status,
                new_reason,
                new_completed_at,
                ts,
                ts,
            ])
            .map_err(|e| format!("exec progress: {e}"))?;
        }

        // Publish to MemIndex (pos is still valid because conn mutex serializes all index mutations)
        let mut idx = self
            .index
            .write()
            .map_err(|_| "index lock poisoned".to_string())?;
        let entry = &mut idx.entries[pos];
        entry.summary.scroll_progress = new_prog;
        entry.summary.scroll_y = new_y;
        entry.summary.paragraph_index = new_para;
        entry.summary.status = new_status;
        entry.summary.completed_reason = new_reason;
        entry.summary.completed_at = new_completed_at;
        entry.last_read_at = Some(ts.clone());
        entry.summary.last_read_at = Some(ts);
        let summary_out = entry.summary.clone();
        idx.refresh_entry_at(pos);

        Ok(Some((summary_out, auto)))
    }

    pub fn mark_done(
        &self,
        id: &str,
        reason_in: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<ArticleSummary>, String> {
        let conn = self.conn.lock().map_err(|_| "db lock poisoned".to_string())?;
        let (pos, cur_summary, cur_last_read) = {
            let snap = self
                .index
                .read()
                .map_err(|_| "index lock poisoned".to_string())?;
            let Some(&pos) = snap.by_id.get(id) else {
                return Ok(None);
            };
            let e = &snap.entries[pos];
            if e.summary.status == "done" {
                return Ok(Some(e.summary.clone()));
            }
            (pos, e.summary.clone(), e.last_read_at.clone())
        };

        let reason = if !reason_in.is_empty() {
            reason_in.to_string()
        } else if cur_summary.scroll_progress >= DONE_THRESHOLD {
            "finished".to_string()
        } else {
            "marked_done".to_string()
        };
        let ts = fmt_time(now);

        {
            let mut stmt = conn
                .prepare_cached(SQL_UPSERT_PROGRESS)
                .map_err(|e| format!("prepare mark_done: {e}"))?;
            stmt.execute(params![
                id,
                cur_summary.scroll_progress,
                cur_summary.scroll_y,
                cur_summary.paragraph_index,
                "done",
                &reason,
                &ts,
                &cur_last_read,
                &ts,
            ])
            .map_err(|e| format!("exec mark_done: {e}"))?;
        }

        let mut idx = self
            .index
            .write()
            .map_err(|_| "index lock poisoned".to_string())?;
        let entry = &mut idx.entries[pos];
        entry.summary.status = "done".to_string();
        entry.summary.completed_reason = Some(reason);
        entry.summary.completed_at = Some(ts);
        let out = entry.summary.clone();
        idx.refresh_entry_at(pos);
        Ok(Some(out))
    }

    pub fn reopen(&self, id: &str, now: DateTime<Utc>) -> Result<Option<ArticleSummary>, String> {
        let conn = self.conn.lock().map_err(|_| "db lock poisoned".to_string())?;
        let (pos, cur_summary, cur_last_read) = {
            let snap = self
                .index
                .read()
                .map_err(|_| "index lock poisoned".to_string())?;
            let Some(&pos) = snap.by_id.get(id) else {
                return Ok(None);
            };
            let e = &snap.entries[pos];
            if e.summary.status != "done" {
                return Ok(Some(e.summary.clone()));
            }
            (pos, e.summary.clone(), e.last_read_at.clone())
        };

        let new_status = if cur_summary.scroll_progress > 0.0 {
            "reading"
        } else {
            "unread"
        };
        let ts = fmt_time(now);

        {
            let mut stmt = conn
                .prepare_cached(SQL_UPSERT_PROGRESS)
                .map_err(|e| format!("prepare reopen: {e}"))?;
            stmt.execute(params![
                id,
                cur_summary.scroll_progress,
                cur_summary.scroll_y,
                cur_summary.paragraph_index,
                new_status,
                Option::<String>::None,
                Option::<String>::None,
                &cur_last_read,
                &ts,
            ])
            .map_err(|e| format!("exec reopen: {e}"))?;
        }

        let mut idx = self
            .index
            .write()
            .map_err(|_| "index lock poisoned".to_string())?;
        let entry = &mut idx.entries[pos];
        entry.summary.status = new_status.to_string();
        entry.summary.completed_reason = None;
        entry.summary.completed_at = None;
        let out = entry.summary.clone();
        idx.refresh_entry_at(pos);
        Ok(Some(out))
    }

    pub fn set_queue(
        &self,
        id: &str,
        patch: crate::models::QueuePatch,
        now: DateTime<Utc>,
    ) -> Result<Option<ArticleSummary>, String> {
        let conn = self.conn.lock().map_err(|_| "db lock poisoned".to_string())?;
        let (_pos, mut summary, last_read) = {
            let snap = self
                .index
                .read()
                .map_err(|_| "index lock poisoned".to_string())?;
            let Some(&pos) = snap.by_id.get(id) else {
                return Ok(None);
            };
            let e = &snap.entries[pos];
            (pos, e.summary.clone(), e.last_read_at.clone())
        };
        if let Some(v) = patch.pinned {
            summary.pinned = v;
        }
        if let Some(v) = patch.dismissed {
            summary.dismissed = v;
        }
        if patch.clear_snooze == Some(true) {
            summary.snoozed_until = None;
        } else if let Some(until) = patch.snoozed_until {
            summary.snoozed_until = if until.trim().is_empty() {
                None
            } else {
                Some(until)
            };
        }
        let ts = fmt_time(now);
        conn.execute(
            "INSERT INTO article_progress (id, scroll_progress, scroll_y, paragraph_index, status, completed_reason, completed_at, last_read_at, updated_at, pinned, dismissed, snoozed_until)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(id) DO UPDATE SET pinned = excluded.pinned, dismissed = excluded.dismissed, snoozed_until = excluded.snoozed_until, updated_at = excluded.updated_at",
            params![
                id,
                summary.scroll_progress,
                summary.scroll_y,
                summary.paragraph_index,
                summary.status,
                summary.completed_reason,
                summary.completed_at,
                last_read,
                ts,
                if summary.pinned { 1 } else { 0 },
                if summary.dismissed { 1 } else { 0 },
                summary.snoozed_until,
            ],
        )
        .map_err(|e| format!("queue patch: {e}"))?;
        drop(conn);
        self.reload_index()?;
        Ok(self.get_summary(id))
    }

    pub fn get_summary(&self, id: &str) -> Option<ArticleSummary> {
        let snap = self.index.read().ok()?;
        let &pos = snap.by_id.get(id)?;
        Some(snap.entries[pos].summary.clone())
    }

    pub fn insert_imported(
        &self,
        id: &str,
        title: &str,
        source_url: &str,
        body_text: &str,
        blocks_json: &str,
        now: DateTime<Utc>,
    ) -> Result<ArticleSummary, String> {
        let words = crate::content::count_words(body_text);
        let rt = crate::models::read_time_min(words);
        let ts = fmt_time(now);
        let preview = crate::content::preview(&crate::content::build_blocks(body_text), 200);
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO articles (id, title, author_name, author_handle, published_at, bookmarked_at, bookmarked_at_estimated,
                   folder_rank, word_count, read_time_min, needs_summary_popup, short_summary, preview, source_url, external_url, content_type, lang,
                   body_text, blocks_json, links_json, quoted_json, media_json, content_hash, in_folder, created_at, updated_at)
                 VALUES (?1,?2,'Imported','imported',?3,?3,0,0,?4,?5,0,NULL,?6,?7,?7,'external_link','',?8,?9,'[]',NULL,'[]',?10,1,?3,?3)
                 ON CONFLICT(id) DO UPDATE SET title=excluded.title, body_text=excluded.body_text, blocks_json=excluded.blocks_json,
                   word_count=excluded.word_count, read_time_min=excluded.read_time_min, preview=excluded.preview, updated_at=excluded.updated_at",
                params![id, title, ts, words, rt, preview, source_url, body_text, blocks_json, id],
            )
            .map_err(|e| format!("insert imported: {e}"))?;
            Ok(())
        })?;
        self.get_summary(id)
            .ok_or_else(|| "imported article missing after insert".to_string())
    }

    pub fn with_conn<F, T>(&self, f: F) -> Result<T, String>
    where
        F: FnOnce(&mut Connection) -> Result<T, String>,
    {
        let mut conn = self.conn.lock().map_err(|_| "db lock poisoned".to_string())?;
        let res = f(&mut conn)?;
        self.reload_index_locked(&conn)?;
        Ok(res)
    }

    pub fn meta(&self, key: &str) -> Option<String> {
        let conn = self.conn.lock().ok()?;
        conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    // P0-1 durability: temporarily elevate to synchronous = FULL for token writes
    // so rotated single-use OAuth refresh tokens survive abrupt power loss.
    pub fn save_x_tokens(&self, origin: &str, access: &str, refresh: &str) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|_| "db lock poisoned".to_string())?;
        let _ = conn.execute_batch("PRAGMA synchronous = FULL;");
        let res = conn
            .execute(
                "INSERT INTO meta (key, value) VALUES ('x_token_origin', ?1), ('x_access_token', ?2), ('x_refresh_token', ?3)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![origin, access, refresh],
            )
            .map_err(|e| format!("save x tokens: {e}"));
        let _ = conn.execute_batch("PRAGMA synchronous = NORMAL;");
        res.map(|_| ())
    }

    pub fn x_tokens(&self, origin: &str) -> Option<(String, String)> {
        if self.meta("x_token_origin").as_deref() != Some(origin) {
            return None;
        }
        let access = self.meta("x_access_token")?;
        let refresh = self.meta("x_refresh_token").unwrap_or_default();
        Some((access, refresh))
    }

    pub fn checkpoint_wal(&self) -> Result<(), String> {
        if self.is_memory {
            return Ok(());
        }
        let conn = self.conn.lock().map_err(|_| "db lock poisoned".to_string())?;
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .map_err(|e| format!("wal_checkpoint: {e}"))
    }
}

pub fn token_origin(refresh: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(refresh.as_bytes());
    hex::encode(hasher.finalize())
}
