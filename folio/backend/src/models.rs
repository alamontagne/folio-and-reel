use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

pub const VERSION: &str = "pass3-0.1.0";
pub const DONE_THRESHOLD: f64 = 0.98;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Block {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub media_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub alt: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Link {
    pub url: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuotedPost {
    pub id: String,
    pub author_handle: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Media {
    pub media_key: String,
    #[serde(default)]
    pub r#type: String,
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceItem {
    pub id: String,
    pub content_type: String,
    pub title: Option<String>,
    #[serde(default)]
    pub author_name: String,
    #[serde(default)]
    pub author_handle: String,
    pub published_at: String,
    #[serde(default)]
    pub source_url: String,
    pub external_url: Option<String>,
    #[serde(default)]
    pub lang: String,
    #[serde(default)]
    pub body_text: String,
    #[serde(default)]
    pub links: Vec<Link>,
    pub quoted_post: Option<QuotedPost>,
    #[serde(default)]
    pub media: Vec<Media>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Unavailable {
    pub id: String,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct FolderSnapshot {
    pub folder_id: String,
    pub folder_name: String,
    pub ids: Vec<String>,
    pub items: Vec<SourceItem>,
    pub unavailable: Vec<Unavailable>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArticleSummary {
    pub id: String,
    pub title: String,
    pub author_name: String,
    pub author_handle: String,
    pub published_at: String,
    pub bookmarked_at: String,
    pub bookmarked_at_estimated: bool,
    pub word_count: i64,
    pub read_time_min: i64,
    pub needs_summary_popup: bool,
    pub short_summary: Option<String>,
    pub scroll_progress: f64,
    pub scroll_y: i64,
    pub paragraph_index: i64,
    pub status: String,
    pub completed_reason: Option<String>,
    pub completed_at: Option<String>,
    pub source_url: String,
    pub external_url: Option<String>,
    pub content_type: String,
    pub preview: String,
    pub in_folder: bool,
    pub last_read_at: Option<String>,
    pub pinned: bool,
    pub dismissed: bool,
    pub snoozed_until: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ArticleDetailView<'a> {
    #[serde(flatten)]
    pub summary: &'a ArticleSummary,
    pub lang: &'a str,
    pub body_text: &'a str,
    pub blocks: &'a RawValue,
    pub links: &'a RawValue,
    pub quoted_post: Option<&'a RawValue>,
    pub media: &'a RawValue,
    pub paragraph_count: usize,
    pub last_read_at: Option<&'a str>,
    pub prev_id: Option<&'a str>,
    pub next_id: Option<&'a str>,
}

#[derive(Debug, Serialize)]
pub struct ProgressResponse {
    #[serde(flatten)]
    pub article: ArticleSummary,
    pub auto_completed: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProgressPatch {
    pub scroll_progress: Option<f64>,
    pub scroll_y: Option<i64>,
    pub paragraph_index: Option<i64>,
    /// Client clock for last-write-wins merge. Older writes are ignored.
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct QueuePatch {
    pub pinned: Option<bool>,
    pub dismissed: Option<bool>,
    pub snoozed_until: Option<String>,
    pub clear_snooze: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusCounts {
    pub unread: usize,
    pub reading: usize,
    pub done: usize,
    pub all: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonthBucket {
    pub month: String,
    pub saved: usize,
    pub completed: usize,
    pub finished: usize,
    pub marked_done: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncResult {
    pub ok: bool,
    pub provider: String,
    pub folder_id: String,
    pub folder_name: String,
    pub started_at: String,
    pub finished_at: String,
    pub duration_ms: i64,
    pub folder_items: usize,
    pub added: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub removed_from_folder: usize,
    pub unavailable: Vec<Unavailable>,
    pub summaries_generated: usize,
    pub total_articles: usize,
}

#[derive(Debug, Clone)]
pub struct ListQuery {
    pub status: String,
    pub sort: String,
    pub order: String,
    pub limit: usize,
    pub offset: usize,
    pub content_type: String,
    pub q: String,
}

impl Default for ListQuery {
    fn default() -> Self {
        Self {
            status: "all".to_string(),
            sort: "published_at".to_string(),
            order: "desc".to_string(),
            limit: 100,
            offset: 0,
            content_type: String::new(),
            q: String::new(),
        }
    }
}

pub fn fmt_time(dt: chrono::DateTime<chrono::Utc>) -> String {
    dt.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

pub fn read_time_min(words: i64) -> i64 {
    let m = ((words as f64) / 238.0).ceil() as i64;
    m.max(1)
}
