use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::collections::HashMap;

pub const VERSION: &str = "pass2-0.1.0";
pub const WATCH_THRESHOLD: f64 = 0.95;

pub fn fmt_time(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Secs, true)
}

pub fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

pub fn round4(v: f64) -> f64 {
    (v * 10000.0).round() / 10000.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Variant {
    pub bit_rate: Option<i64>,
    pub content_type: String,
    pub url: String,
    pub width: Option<i32>,
    pub height: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuotedPost {
    pub id: String,
    pub author_handle: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceItem {
    pub id: String,
    pub title: String,
    pub text: String,
    pub author_name: String,
    pub author_handle: String,
    pub published_at: String,
    pub source_url: String,
    pub lang: String,
    pub duration_sec: f64,
    pub thumbnail_url: Option<String>,
    pub video_url: String,
    pub hls_url: Option<String>,
    pub video_width: Option<i32>,
    pub video_height: Option<i32>,
    pub video_bitrate: Option<i64>,
    pub media_key: String,
    pub video_source: String,
    pub video_post_id: String,
    pub variants: Vec<Variant>,
    pub quoted_post: Option<QuotedPost>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Unavailable {
    pub id: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Skipped {
    pub id: String,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct FolderSnapshot {
    pub folder_id: String,
    pub folder_name: String,
    pub ids: Vec<String>,
    pub items: Vec<SourceItem>,
    pub skipped: Vec<Skipped>,
    pub unavailable: Vec<Unavailable>,
    /// False when upstream reported a partial listing: absence then proves nothing.
    pub complete: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Video {
    pub id: String,
    pub title: String,
    pub text: String,
    pub author_name: String,
    pub author_handle: String,
    pub published_at: String,
    pub bookmarked_at: String,
    pub bookmarked_at_estimated: bool,
    pub duration_sec: f64,
    pub thumbnail_url: Option<String>,
    pub video_url: String,
    pub hls_url: Option<String>,
    pub video_width: Option<i32>,
    pub video_height: Option<i32>,
    pub video_bitrate: Option<i64>,
    pub source_url: String,
    pub media_key: String,
    pub video_source: String,
    pub video_post_id: String,
    pub current_time_sec: f64,
    pub max_time_sec: f64,
    pub progress: f64,
    pub status: String,
    pub completed_reason: Option<String>,
    pub completed_at: Option<String>,
    pub last_played_at: Option<String>,
    pub plex_status: String,
    pub plex_path: Option<String>,
    pub plex_error: Option<String>,
    pub plex_saved_at: Option<String>,
    pub plex_bytes: Option<i64>,
    pub in_folder: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct NavItem {
    pub id: String,
    pub title: String,
}

#[derive(Debug, Serialize)]
pub struct VideoDetail {
    #[serde(flatten)]
    pub video: Video,
    pub lang: String,
    pub variants: Box<RawValue>,
    pub quoted_post: Box<RawValue>,
    pub prev_id: Option<String>,
    pub next_id: Option<String>,
    pub prev: Option<NavItem>,
    pub next: Option<NavItem>,
}

#[derive(Debug, Serialize)]
pub struct ProgressResponse {
    #[serde(flatten)]
    pub video: Video,
    pub auto_completed: bool,
}

#[derive(Debug, Default, Deserialize)]
pub struct ProgressPatch {
    pub current_time_sec: Option<f64>,
    pub duration_sec: Option<f64>,
    pub progress: Option<f64>,
    /// Client clock for last-write-wins merge. Older writes are ignored.
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ListQuery {
    pub status: String,
    pub plex_status: String,
    pub sort: String,
    pub order: String,
    pub limit: usize,
    pub offset: usize,
    pub q: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct MonthBucket {
    pub month: String,
    pub saved: usize,
    pub watched: usize,
    pub finished: usize,
    pub marked_watched: usize,
    pub saved_to_plex: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Stats {
    pub total_saved: usize,
    pub watched: usize,
    pub finished: usize,
    pub marked_watched: usize,
    pub in_progress: usize,
    pub unread: usize,
    pub completion_rate: f64,
    pub total_watch_time_sec: f64,
    pub total_duration_sec: f64,
    pub remaining_sec: f64,
    pub saved_to_plex: usize,
    pub plex_counts: HashMap<String, usize>,
    pub in_folder_now: usize,
    pub removed_from_folder: usize,
    pub last_sync_at: Option<String>,
    pub recent_watched: Vec<Video>,
    pub by_month: Vec<MonthBucket>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SyncResult {
    pub ok: bool,
    pub provider: String,
    pub folder_id: String,
    pub folder_name: String,
    pub started_at: String,
    pub finished_at: String,
    pub duration_ms: i64,
    pub folder_items: usize,
    pub video_items: usize,
    pub added: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub skipped_no_video: Vec<Skipped>,
    pub removed_from_folder: usize,
    pub unavailable: Vec<Unavailable>,
    pub total_videos: usize,
}

pub fn plex_filename(published_at: &str, handle: &str, id: &str) -> String {
    let date = if published_at.len() >= 10
        && published_at.as_bytes()[4] == b'-'
        && published_at.as_bytes()[7] == b'-'
        && published_at[..4].bytes().all(|b| b.is_ascii_digit())
        && published_at[5..7].bytes().all(|b| b.is_ascii_digit())
        && published_at[8..10].bytes().all(|b| b.is_ascii_digit())
    {
        &published_at[..10]
    } else {
        "0000-00-00"
    };
    let clean_handle: String = handle
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    let h = if clean_handle.is_empty() {
        "unknown"
    } else {
        &clean_handle
    };
    let clean_id: String = id.chars().filter(|c| c.is_ascii_digit()).collect();
    let id_part = if clean_id.is_empty() { "0" } else { &clean_id };
    format!("{date}_{h}_{id_part}.mp4")
}
