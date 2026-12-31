use crate::content::{build_blocks, count_words, fallback_title, preview, short_summary};
use crate::models::{SourceItem, SyncResult, fmt_time, read_time_min};
use crate::provider::Provider;
use crate::store::Store;
use chrono::Utc;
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
    pub summary_min_words: i64,
    run_mu: Mutex<()>,
    flight_mu: Mutex<Option<Arc<InFlight>>>,
}

impl Syncer {
    pub fn new(store: Arc<Store>, provider: Arc<dyn Provider>, summary_min_words: i64) -> Self {
        Self {
            store,
            provider,
            summary_min_words,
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

    fn hash_item(&self, it: &SourceItem) -> String {
        let payload = serde_json::to_vec(&(CONTENT_VERSION, self.summary_min_words, it))
            .unwrap_or_default();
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
        let started_at = fmt_time(Utc::now());
        let known = self.store.known_hashes()?;
        let snap = self.provider.fetch(&known, full).await?;

        let now_ts = fmt_time(Utc::now());
        let mut rank: HashMap<String, i64> = HashMap::new();
        for id in &snap.ids {
            if !rank.contains_key(id) {
                let next_rank = rank.len() as i64;
                rank.insert(id.clone(), next_rank);
            }
        }

        let folder_items = rank.len();
        let provider_name = self.provider.name().to_string();
        let summary_min_words = self.summary_min_words;

        struct PreparedItem {
            it: SourceItem,
            title: String,
            words: i64,
            rt: i64,
            needs: bool,
            summary: Option<String>,
            prev_text: String,
            blocks_json: String,
            links_json: String,
            quoted_json: Option<String>,
            media_json: String,
            hash: String,
            folder_rank: i64,
        }

        let mut seen = HashSet::new();
        let mut prepared = Vec::with_capacity(snap.items.len());
        for mut it in snap.items {
            if !seen.insert(it.id.clone()) {
                continue;
            }
            it.source_url = crate::ssrf::sanitize_http_url(&it.source_url).unwrap_or_default();
            it.external_url = it
                .external_url
                .as_deref()
                .and_then(crate::ssrf::sanitize_http_url);
            it.links.retain(|l| crate::ssrf::is_ordinary_http_url(&l.url));
            for m in &mut it.media {
                m.url = m.url.as_deref().and_then(crate::ssrf::sanitize_http_url);
            }
            let blocks = build_blocks(&it.body_text);
            let words = count_words(&it.body_text);
            let rt = read_time_min(words);
            let title = it
                .title
                .as_deref()
                .filter(|t| !t.is_empty())
                .map(|t| t.to_string())
                .unwrap_or_else(|| fallback_title(&blocks));
            let needs = words >= summary_min_words;
            let summary = if needs {
                Some(short_summary(&blocks, 60))
            } else {
                None
            };
            let prev_text = preview(&blocks, 200);
            let blocks_json = serde_json::to_string(&blocks).unwrap_or_else(|_| "[]".into());
            let links_json = serde_json::to_string(&it.links).unwrap_or_else(|_| "[]".into());
            let quoted_json = it
                .quoted_post
                .as_ref()
                .and_then(|q| serde_json::to_string(q).ok());
            let media_json = serde_json::to_string(&it.media).unwrap_or_else(|_| "[]".into());
            let hash = self.hash_item(&it);
            let folder_rank = *rank.get(&it.id).unwrap_or(&0);

            prepared.push(PreparedItem {
                it,
                title,
                words,
                rt,
                needs,
                summary,
                prev_text,
                blocks_json,
                links_json,
                quoted_json,
                media_json,
                hash,
                folder_rank,
            });
        }

        let unavail_list = snap.unavailable.clone();
        let mut added = 0usize;
        let mut updated = 0usize;
        let mut unchanged = 0usize;
        let mut removed_from_folder = 0usize;
        let mut summaries_generated = 0usize;

        self.store.with_conn(|conn| {
            let tx = conn
                .transaction()
                .map_err(|e| format!("begin sync tx: {e}"))?;

            for p in &prepared {
                match known.get(&p.it.id) {
                    None => {
                        tx.execute(
                            "INSERT INTO articles (id, title, author_name, author_handle, published_at, bookmarked_at, bookmarked_at_estimated,
                               folder_rank, word_count, read_time_min, needs_summary_popup, short_summary, preview, source_url, external_url, content_type, lang,
                               body_text, blocks_json, links_json, quoted_json, media_json, content_hash, in_folder, created_at, updated_at)
                             VALUES (?1,?2,?3,?4,?5,?6,1,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,1,?23,?24)",
                            params![
                                p.it.id,
                                p.title,
                                p.it.author_name,
                                p.it.author_handle,
                                p.it.published_at,
                                now_ts,
                                p.folder_rank,
                                p.words,
                                p.rt,
                                if p.needs { 1 } else { 0 },
                                p.summary,
                                p.prev_text,
                                p.it.source_url,
                                p.it.external_url,
                                p.it.content_type,
                                p.it.lang,
                                p.it.body_text,
                                p.blocks_json,
                                p.links_json,
                                p.quoted_json,
                                p.media_json,
                                p.hash,
                                now_ts,
                                now_ts,
                            ],
                        )
                        .map_err(|e| format!("insert article {}: {e}", p.it.id))?;
                        added += 1;
                        if p.needs {
                            summaries_generated += 1;
                        }
                    }
                    Some(prev_hash) if prev_hash == &p.hash => {
                        unchanged += 1;
                        tx.execute(
                            "UPDATE articles SET folder_rank = ?1, in_folder = 1 WHERE id = ?2",
                            params![p.folder_rank, p.it.id],
                        )
                        .map_err(|e| format!("update rank {}: {e}", p.it.id))?;
                    }
                    Some(_) => {
                        tx.execute(
                            "UPDATE articles SET title = ?1, author_name = ?2, author_handle = ?3, published_at = ?4,
                               word_count = ?5, read_time_min = ?6, needs_summary_popup = ?7, short_summary = ?8, preview = ?9,
                               source_url = ?10, external_url = ?11, content_type = ?12, lang = ?13, body_text = ?14,
                               blocks_json = ?15, links_json = ?16, quoted_json = COALESCE(?17, quoted_json), media_json = ?18,
                               content_hash = ?19, folder_rank = ?20, in_folder = 1, updated_at = ?21 WHERE id = ?22",
                            params![
                                p.title,
                                p.it.author_name,
                                p.it.author_handle,
                                p.it.published_at,
                                p.words,
                                p.rt,
                                if p.needs { 1 } else { 0 },
                                p.summary,
                                p.prev_text,
                                p.it.source_url,
                                p.it.external_url,
                                p.it.content_type,
                                p.it.lang,
                                p.it.body_text,
                                p.blocks_json,
                                p.links_json,
                                p.quoted_json,
                                p.media_json,
                                p.hash,
                                p.folder_rank,
                                now_ts,
                                p.it.id,
                            ],
                        )
                        .map_err(|e| format!("update article {}: {e}", p.it.id))?;
                        updated += 1;
                        if p.needs {
                            summaries_generated += 1;
                        }
                    }
                }
            }

            let mut unavail_set = HashSet::new();
            for u in &unavail_list {
                unavail_set.insert(u.id.clone());
                tx.execute(
                    "INSERT INTO unavailable (id, reason, seen_at) VALUES (?1, ?2, ?3)
                     ON CONFLICT(id) DO UPDATE SET reason = excluded.reason, seen_at = excluded.seen_at",
                    params![u.id, u.reason, now_ts],
                )
                .map_err(|e| format!("upsert unavailable: {e}"))?;
            }

            for (id, &r) in &rank {
                if known.contains_key(id) && !seen.contains(id) && !unavail_set.contains(id) {
                    unchanged += 1;
                    tx.execute(
                        "UPDATE articles SET folder_rank = ?1, in_folder = 1 WHERE id = ?2",
                        params![r, id],
                    )
                    .map_err(|e| format!("update existing rank: {e}"))?;
                }
            }

            for id in known.keys() {
                if !rank.contains_key(id) {
                    let n = tx
                        .execute(
                            "UPDATE articles SET in_folder = 0 WHERE id = ?1 AND in_folder = 1",
                            params![id],
                        )
                        .map_err(|e| format!("mark removed: {e}"))?;
                    removed_from_folder += n;
                }
            }

            tx.execute(
                "INSERT INTO meta (key, value) VALUES ('last_sync_at', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![now_ts],
            )
            .map_err(|e| format!("update last_sync_at: {e}"))?;

            tx.commit().map_err(|e| format!("commit sync tx: {e}"))?;
            Ok(())
        })?;

        let total_articles = self.store.count().unwrap_or(0);
        Ok(SyncResult {
            ok: true,
            provider: provider_name,
            folder_id: snap.folder_id,
            folder_name: snap.folder_name,
            started_at,
            finished_at: fmt_time(Utc::now()),
            duration_ms: start.elapsed().as_millis() as i64,
            folder_items,
            added,
            updated,
            unchanged,
            removed_from_folder,
            unavailable: unavail_list,
            summaries_generated,
            total_articles,
        })
    }
}
