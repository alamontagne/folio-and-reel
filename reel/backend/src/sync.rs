use crate::models::{SourceItem, SyncResult, fmt_time};
use crate::provider::Provider;
use crate::store::Store;
use chrono::{Duration as ChronoDuration, Utc};
use rusqlite::params;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, watch};

const CONTENT_VERSION: u32 = 2;
pub const SYNC_BUDGET: Duration = Duration::from_secs(120);

struct InFlight {
    full: bool,
    rx: watch::Receiver<Option<Result<SyncResult, String>>>,
}

pub struct Syncer {
    pub store: Arc<Store>,
    pub provider: Arc<dyn Provider>,
    run_mu: Mutex<()>,
    flight_mu: Mutex<Option<Arc<InFlight>>>,
}

impl Syncer {
    pub fn new(store: Arc<Store>, provider: Arc<dyn Provider>) -> Self {
        Self {
            store,
            provider,
            run_mu: Mutex::new(()),
            flight_mu: Mutex::new(None),
        }
    }

    pub async fn shared(self: &Arc<Self>, full: bool) -> Result<SyncResult, String> {
        let mut rx = {
            let mut guard = self.flight_mu.lock().await;
            let reuse = match guard.as_ref() {
                Some(f) if !(full && !f.full) => Some(f.rx.clone()),
                _ => None,
            };
            if let Some(rx) = reuse {
                rx
            } else {
                let (tx, rx) = watch::channel(None);
                let flight = Arc::new(InFlight {
                    full,
                    rx: rx.clone(),
                });
                *guard = Some(flight.clone());
                let me = Arc::clone(self);
                tokio::spawn(async move {
                    let res = me.run(full).await;
                    let _ = tx.send(Some(res));
                    let mut g = me.flight_mu.lock().await;
                    if g.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, &flight)) {
                        *g = None;
                    }
                });
                rx
            }
        };

        loop {
            if let Some(res) = rx.borrow().clone() {
                return res;
            }
            if rx.changed().await.is_err() {
                return Err("sync task dropped".to_string());
            }
        }
    }

    fn hash_item(it: &SourceItem) -> String {
        let payload = serde_json::to_vec(&(CONTENT_VERSION, it)).unwrap_or_default();
        let digest = Sha256::digest(&payload);
        hex::encode(&digest[..8])
    }

    pub async fn run(&self, full: bool) -> Result<SyncResult, String> {
        let _guard = self.run_mu.lock().await;
        tokio::time::timeout(SYNC_BUDGET, self.run_inner(full))
            .await
            .map_err(|_| "sync timed out after 120s".to_string())?
    }

    async fn run_inner(&self, full: bool) -> Result<SyncResult, String> {
        let start = Instant::now();
        let started_at_dt = Utc::now();
        let started_at = fmt_time(started_at_dt);
        let known = self.store.known_hashes()?;
        let snap = self.provider.fetch(&known, full).await?;

        let mut rank: HashMap<String, i64> = HashMap::new();
        for id in &snap.ids {
            if !rank.contains_key(id) {
                let next = rank.len() as i64;
                rank.insert(id.clone(), next);
            }
        }
        let folder_items = rank.len();
        let folder_set: HashSet<String> = rank.keys().cloned().collect();

        let now_dt = Utc::now();
        let now_ts = fmt_time(now_dt);

        struct Prepared {
            it: SourceItem,
            variants_json: String,
            quoted_json: Option<String>,
            hash: String,
            bookmarked_at: String,
        }

        let mut seen = HashSet::new();
        let mut prepared = Vec::with_capacity(snap.items.len());
        for mut it in snap.items {
            if !seen.insert(it.id.clone()) {
                continue;
            }
            it.source_url = crate::ssrf::sanitize_http_url(&it.source_url).unwrap_or_default();
            it.video_url = crate::ssrf::sanitize_http_url(&it.video_url).unwrap_or_default();
            it.thumbnail_url = it
                .thumbnail_url
                .as_deref()
                .and_then(crate::ssrf::sanitize_http_url);
            it.hls_url = it.hls_url.as_deref().and_then(crate::ssrf::sanitize_http_url);
            for v in &mut it.variants {
                if !crate::ssrf::is_ordinary_http_url(&v.url) {
                    v.url.clear();
                }
            }
            it.variants.retain(|v| !v.url.is_empty());
            let r = *rank.get(&it.id).unwrap_or(&0);
            let bm_at = fmt_time(now_dt - ChronoDuration::seconds(r));
            let variants_json =
                serde_json::to_string(&it.variants).unwrap_or_else(|_| "[]".to_string());
            let quoted_json = it
                .quoted_post
                .as_ref()
                .and_then(|q| serde_json::to_string(q).ok());
            let hash = Self::hash_item(&it);
            prepared.push(Prepared {
                it,
                variants_json,
                quoted_json,
                hash,
                bookmarked_at: bm_at,
            });
        }

        let mut added = 0usize;
        let mut updated = 0usize;
        let mut unchanged = 0usize;
        let mut removed_from_folder = 0usize;

        let hydrated_count = prepared.len();
        let skipped_known = folder_set
            .iter()
            .filter(|id| known.contains_key(*id) && !seen.contains(*id))
            .count();
        unchanged += skipped_known;

        self.store.with_conn(|conn| {
            let tx = conn.transaction().map_err(|e| format!("begin sync tx: {e}"))?;

            for p in &prepared {
                let it = &p.it;
                match known.get(&it.id) {
                    None => {
                        tx.execute(
                            "INSERT INTO videos (
                                id, title, text, author_name, author_handle,
                                published_at, bookmarked_at, bookmarked_at_estimated,
                                duration_sec, thumbnail_url, video_url, hls_url,
                                video_width, video_height, video_bitrate,
                                source_url, media_key, video_source, video_post_id,
                                lang, variants_json, quoted_post_json,
                                in_folder, content_hash, created_at, updated_at
                             ) VALUES (
                                ?1, ?2, ?3, ?4, ?5,
                                ?6, ?7, 1,
                                ?8, ?9, ?10, ?11,
                                ?12, ?13, ?14,
                                ?15, ?16, ?17, ?18,
                                ?19, ?20, ?21,
                                1, ?22, ?23, ?23
                             )",
                            params![
                                it.id,
                                it.title,
                                it.text,
                                it.author_name,
                                it.author_handle,
                                it.published_at,
                                p.bookmarked_at,
                                it.duration_sec,
                                it.thumbnail_url,
                                it.video_url,
                                it.hls_url,
                                it.video_width,
                                it.video_height,
                                it.video_bitrate,
                                it.source_url,
                                it.media_key,
                                it.video_source,
                                it.video_post_id,
                                it.lang,
                                p.variants_json,
                                p.quoted_json,
                                p.hash,
                                now_ts,
                            ],
                        )
                        .map_err(|e| format!("insert video {}: {e}", it.id))?;

                        tx.execute(
                            "INSERT OR IGNORE INTO video_progress (video_id, updated_at) VALUES (?1, ?2)",
                            params![it.id, now_ts],
                        )
                        .map_err(|e| format!("insert progress {}: {e}", it.id))?;

                        added += 1;
                    }
                    Some(old_hash) if old_hash != &p.hash => {
                        tx.execute(
                            "UPDATE videos SET
                                title = ?1, text = ?2, author_name = ?3, author_handle = ?4,
                                published_at = ?5, duration_sec = ?6, thumbnail_url = ?7,
                                video_url = ?8, hls_url = ?9, video_width = ?10, video_height = ?11,
                                video_bitrate = ?12, source_url = ?13, media_key = ?14,
                                video_source = ?15, video_post_id = ?16, lang = ?17,
                                variants_json = ?18, quoted_post_json = ?19,
                                in_folder = 1, content_hash = ?20, updated_at = ?21
                             WHERE id = ?22",
                            params![
                                it.title,
                                it.text,
                                it.author_name,
                                it.author_handle,
                                it.published_at,
                                it.duration_sec,
                                it.thumbnail_url,
                                it.video_url,
                                it.hls_url,
                                it.video_width,
                                it.video_height,
                                it.video_bitrate,
                                it.source_url,
                                it.media_key,
                                it.video_source,
                                it.video_post_id,
                                it.lang,
                                p.variants_json,
                                p.quoted_json,
                                p.hash,
                                now_ts,
                                it.id,
                            ],
                        )
                        .map_err(|e| format!("update video {}: {e}", it.id))?;
                        updated += 1;
                    }
                    Some(_) => {
                        tx.execute(
                            "UPDATE videos SET in_folder = 1 WHERE id = ?1 AND in_folder = 0",
                            params![it.id],
                        )
                        .map_err(|e| format!("mark in_folder {}: {e}", it.id))?;
                        unchanged += 1;
                    }
                }
            }

            // Re-mark known items that are still in folder (when skipped from hydration)
            for id in &folder_set {
                if known.contains_key(id) && !seen.contains(id) {
                    tx.execute(
                        "UPDATE videos SET in_folder = 1 WHERE id = ?1 AND in_folder = 0",
                        params![id],
                    )
                    .map_err(|e| format!("re-mark in_folder {id}: {e}"))?;
                }
            }

            // Mark items no longer in the folder as in_folder = 0 (preserve watch & plex state)
            for id in known.keys() {
                if snap.complete && !folder_set.contains(id) {
                    let changed = tx
                        .execute(
                            "UPDATE videos SET in_folder = 0, updated_at = ?1 WHERE id = ?2 AND in_folder = 1",
                            params![now_ts, id],
                        )
                        .map_err(|e| format!("mark removed {id}: {e}"))?;
                    if changed > 0 {
                        removed_from_folder += 1;
                    }
                }
            }

            tx.execute(
                "INSERT INTO meta (key, value) VALUES ('last_sync_at', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![now_ts],
            )
            .map_err(|e| format!("save last_sync_at: {e}"))?;

            tx.commit().map_err(|e| format!("commit sync tx: {e}"))?;
            Ok(())
        })?;

        self.store
            .reload_index()
            .map_err(|e| format!("reload index after sync: {e}"))?;

        let finished_at = fmt_time(Utc::now());
        let total_videos = self.store.count();
        let video_items = hydrated_count + skipped_known;

        Ok(SyncResult {
            ok: true,
            provider: self.provider.name().to_string(),
            folder_id: snap.folder_id,
            folder_name: snap.folder_name,
            started_at,
            finished_at,
            duration_ms: start.elapsed().as_millis() as i64,
            folder_items,
            video_items,
            added,
            updated,
            unchanged,
            skipped_no_video: snap.skipped,
            removed_from_folder,
            unavailable: snap.unavailable,
            total_videos,
        })
    }
}
