use crate::content::{build_blocks, fallback_title, preview, short_summary};
use crate::provider::{FixtureProvider, Provider, XApiProvider, XEntities, XUrlEntity, clean_text, is_x_url};
use crate::server::{AppState, build_router};
use crate::store::{Store, token_origin};
use crate::sync::Syncer;
use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use axum::routing::{get, post};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tempfile::TempDir;
use tower::ServiceExt;

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/to-read.fixture.json")
}

async fn make_app(
    db_path: &str,
    static_dir: Option<PathBuf>,
    api_token: Option<String>,
    trusted_origins: Vec<String>,
    allowed_hosts: Vec<String>,
) -> (Router, Arc<Store>, Arc<Syncer>) {
    let store = Arc::new(Store::open(db_path).expect("open store"));
    let provider = Arc::new(FixtureProvider {
        path: fixture_path(),
        live_path: None,
    });
    let syncer = Arc::new(Syncer::new(Arc::clone(&store), provider, 600));
    syncer.run(false).await.expect("initial seed sync");
    let state = AppState::new(
        Arc::clone(&store),
        Arc::clone(&syncer),
        static_dir,
        api_token,
        trusted_origins,
        allowed_hosts,
    )
    .expect("app state");
    (build_router(state), store, syncer)
}

async fn req_json(
    app: &Router,
    method: Method,
    uri: &str,
    body: Option<&str>,
    extra_headers: &[(&str, &str)],
) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri);
    if body.is_some() {
        b = b.header(header::CONTENT_TYPE, "application/json");
    }
    for (k, v) in extra_headers {
        b = b.header(*k, *v);
    }
    let req = b
        .body(Body::from(body.unwrap_or("").to_string()))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 10 * 1024 * 1024)
        .await
        .unwrap();
    let val = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, val)
}

#[test]
fn test_content_parsing_and_cleaning() {
    let body = "# Main Heading\n\n- First item\n> A great quote\nShort Title Case\nThis is sentence one. This is sentence two! And sentence three?";
    let blocks = build_blocks(body);
    assert_eq!(blocks.len(), 5);
    assert_eq!(blocks[0].kind, "heading");
    assert_eq!(blocks[0].text, "Main Heading");
    assert_eq!(blocks[1].kind, "list_item");
    assert_eq!(blocks[1].text, "First item");
    assert_eq!(blocks[2].kind, "quote");
    assert_eq!(blocks[2].text, "A great quote");
    assert_eq!(blocks[3].kind, "heading");
    assert_eq!(blocks[4].kind, "paragraph");

    let sum = short_summary(&blocks, 60);
    assert!(sum.contains("sentence one."));
    assert!(!preview(&blocks, 40).is_empty());
    assert_eq!(fallback_title(&blocks), "Main Heading");

    assert!(is_x_url("https://x.com/user/status/123"));
    assert!(is_x_url("https://t.co/abc"));
    assert!(!is_x_url("https://example.com/foo"));

    let ents = XEntities {
        urls: vec![
            XUrlEntity {
                url: "https://t.co/self".into(),
                expanded_url: "https://x.com/u/status/999/photo/1".into(),
                display_url: "pic.x.com/abc".into(),
            },
            XUrlEntity {
                url: "https://t.co/ext".into(),
                expanded_url: "https://blog.example.com/post".into(),
                display_url: "blog.example.com/post".into(),
            },
        ],
    };
    let cleaned = clean_text(
        "A &amp; B &lt; C &gt; D &amp;lt;b&amp;gt; https://t.co/ext https://t.co/self",
        Some(&ents),
        &["999"],
    );
    // &amp; decoded last so &amp;lt;b&amp;gt; becomes literal &lt;b&gt; (not <b>)
    assert_eq!(cleaned, "A & B < C > D &lt;b&gt; blog.example.com/post");
}

#[tokio::test]
async fn test_api_contract_and_progress_lifecycle() {
    let (app, _store, _syncer) = make_app(":memory:", None, None, vec![], vec![]).await;

    // Health GET + HEAD
    let (st, h) = req_json(&app, Method::GET, "/api/health", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(h["status"], "ok");
    assert_eq!(h["impl"], "rust");
    let count = h["articles"].as_u64().unwrap();
    assert!(count > 0);

    let (st_head, _) = req_json(&app, Method::HEAD, "/api/health", None, &[]).await;
    assert_eq!(st_head, StatusCode::OK);

    // Idempotent sync
    let (st, sy) = req_json(&app, Method::POST, "/api/sync", Some("{}"), &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sy["added"], 0);
    assert_eq!(sy["total_articles"], count);

    // List articles
    let (st, list) = req_json(&app, Method::GET, "/api/articles", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    let items = list["items"].as_array().unwrap();
    assert_eq!(items.len() as u64, count);
    let id0 = items[0]["id"].as_str().unwrap().to_string();
    let id1 = items[1]["id"].as_str().unwrap().to_string();

    // Detail + prev/next neighbors
    let (st, d0) = req_json(&app, Method::GET, &format!("/api/articles/{id0}"), None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert!(d0["prev_id"].is_null());
    assert_eq!(d0["next_id"], id1);

    let (st, d1) = req_json(&app, Method::GET, &format!("/api/articles/{id1}"), None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(d1["prev_id"], id0);

    // Validation
    let (st, _) = req_json(
        &app,
        Method::PATCH,
        &format!("/api/articles/{id0}/progress"),
        Some(r#"{"scroll_progress": 1.5}"#),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = req_json(
        &app,
        Method::PATCH,
        &format!("/api/articles/{id0}/progress"),
        Some(r#"{"scroll_y": -1}"#),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, p) = req_json(
        &app,
        Method::PATCH,
        &format!("/api/articles/{id0}/progress"),
        Some(r#"{"scroll_progress": 0.42, "scroll_y": 5310, "paragraph_index": 18}"#),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(p["status"], "reading");
    assert_eq!(p["auto_completed"], false);

    // Crossing >= 0.98 auto-completes
    let (st, p) = req_json(
        &app,
        Method::PATCH,
        &format!("/api/articles/{id0}/progress"),
        Some(r#"{"scroll_progress": 0.99}"#),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(p["status"], "done");
    assert_eq!(p["completed_reason"], "finished");
    assert_eq!(p["auto_completed"], true);

    // Scrolling back on a done item keeps it done
    let (st, p) = req_json(
        &app,
        Method::PATCH,
        &format!("/api/articles/{id0}/progress"),
        Some(r#"{"scroll_progress": 0.25}"#),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(p["status"], "done");
    assert_eq!(p["scroll_progress"], 0.25);

    // Reopen moves back to reading (since progress > 0) and clears completion
    let (st, r) = req_json(
        &app,
        Method::POST,
        &format!("/api/articles/{id0}/reopen"),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(r["status"], "reading");
    assert!(r["completed_reason"].is_null());

    // Mark done explicitly
    let (st, d) = req_json(
        &app,
        Method::POST,
        &format!("/api/articles/{id1}/done"),
        Some("{}"),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(d["status"], "done");
    assert_eq!(d["completed_reason"], "marked_done");

    // History & stats reflect changes
    let (st, hist) = req_json(&app, Method::GET, "/api/history", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hist["total"], 1);

    let (st, stats) = req_json(&app, Method::GET, "/api/stats", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(stats["completed"], 1);
    assert_eq!(stats["reading"], 1);

    // Literal bounded ?q= search
    let long_q = "a".repeat(201);
    let (st, _) = req_json(&app, Method::GET, &format!("/api/articles?q={long_q}"), None, &[]).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, wild) = req_json(&app, Method::GET, "/api/articles?q=%25", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert!(wild["total"].as_u64().unwrap() < count);
}

#[tokio::test]
async fn test_security_auth_cors_rebinding_and_static_traversal() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("index.html"), "<html>folio</html>").unwrap();
    std::fs::write(dir.path().join("api.js"), "console.log('folio');").unwrap();
    std::fs::write(dir.path().join(".secret"), "topsecret").unwrap();

    // 1. Bearer token auth
    let (app, _, _) = make_app(
        ":memory:",
        Some(dir.path().to_path_buf()),
        Some("super-secret-token".to_string()),
        vec![],
        vec![],
    )
    .await;

    let (st, _) = req_json(&app, Method::GET, "/api/health", None, &[]).await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = req_json(&app, Method::GET, "/api/articles", None, &[]).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    let (st, _) = req_json(
        &app,
        Method::GET,
        "/api/articles",
        None,
        &[("Authorization", "Bearer wrong")],
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    let (st, _) = req_json(
        &app,
        Method::GET,
        "/api/articles",
        None,
        &[("Authorization", "bearer super-secret-token")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Static serving
    let resp = app
        .clone()
        .oneshot(Request::builder().uri("/api.js").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let resp = app
        .clone()
        .oneshot(Request::builder().uri("/.secret").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/../../etc/passwd")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    // 2. Cross-site write protection + P1-4 DNS rebinding Host check when API_TOKEN is unset
    let (app_no_tok, _, _) = make_app(
        ":memory:",
        None,
        None,
        vec!["https://trusted.example.com".to_string()],
        vec!["folio.home.arpa".to_string()],
    )
    .await;

    // DNS rebinding with evil Host -> 403
    let (st, _) = req_json(
        &app_no_tok,
        Method::POST,
        "/api/sync",
        Some("{}"),
        &[("Host", "evil.attacker.com:8789"), ("Origin", "http://evil.attacker.com:8789")],
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Allowed IP literal Host -> 200
    let (st, _) = req_json(
        &app_no_tok,
        Method::GET,
        "/api/articles",
        None,
        &[("Host", "192.0.2.10:8789")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Allowed explicit ALLOWED_HOSTS entry -> 200
    let (st, _) = req_json(
        &app_no_tok,
        Method::GET,
        "/api/articles",
        None,
        &[("Host", "folio.home.arpa")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Cross-site write blocked
    let (st, _) = req_json(
        &app_no_tok,
        Method::POST,
        "/api/sync",
        Some("{}"),
        &[("Host", "localhost:8789"), ("Sec-Fetch-Site", "cross-site"), ("Origin", "https://evil.com")],
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Trusted origin allowed
    let (st, _) = req_json(
        &app_no_tok,
        Method::POST,
        "/api/sync",
        Some("{}"),
        &[
            ("Host", "localhost:8789"),
            ("Sec-Fetch-Site", "cross-site"),
            ("Origin", "https://trusted.example.com"),
        ],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_restart_persistence_lockfile_and_multithreaded_concurrency() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("persist.db").to_string_lossy().to_string();

    let saved_id = {
        let (app, store, _syncer) = make_app(&db_path, None, None, vec![], vec![]).await;

        // P1-8: second Store::open on the same DB must fail due to exclusive flock
        assert!(Store::open(&db_path).is_err());

        let (_, list) = req_json(&app, Method::GET, "/api/articles", None, &[]).await;
        let id = list["items"][0]["id"].as_str().unwrap().to_string();

        // Multi-threaded concurrent PATCH + GET load
        let mut handles = Vec::new();
        for i in 1..=24 {
            let app_c = app.clone();
            let id_c = id.clone();
            handles.push(tokio::spawn(async move {
                let body = format!(
                    r#"{{"scroll_progress": 0.5, "scroll_y": {}, "paragraph_index": {}}}"#,
                    i * 100,
                    i
                );
                let (st, _) = req_json(
                    &app_c,
                    Method::PATCH,
                    &format!("/api/articles/{id_c}/progress"),
                    Some(&body),
                    &[],
                )
                .await;
                assert_eq!(st, StatusCode::OK);
                let (st2, _) = req_json(&app_c, Method::GET, "/api/stats", None, &[]).await;
                assert_eq!(st2, StatusCode::OK);
            }));
        }
        for h in handles {
            h.await.unwrap();
        }

        let (st, _) = req_json(
            &app,
            Method::PATCH,
            &format!("/api/articles/{id}/progress"),
            Some(r#"{"scroll_progress": 0.77, "scroll_y": 4321, "paragraph_index": 12}"#),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        store.checkpoint_wal().expect("checkpoint wal");
        id
    };

    // Reopen fresh Store from same DB file after lock is released
    let store2 = Store::open(&db_path).expect("reopen store");
    let detail_bytes = store2
        .get_detail_json(&saved_id)
        .unwrap()
        .expect("article exists after restart");
    let detail: Value = serde_json::from_slice(&detail_bytes).unwrap();
    assert_eq!(detail["scroll_progress"], 0.77);
    assert_eq!(detail["scroll_y"], 4321);
    assert_eq!(detail["paragraph_index"], 12);
    assert_eq!(detail["status"], "reading");
    assert!(!detail["last_read_at"].is_null());
}

#[tokio::test]
async fn test_p1_5_migrated_db_reopen_survives_reload() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("migrated.db").to_string_lossy().to_string();
    let store = Store::open(&db_path).unwrap();
    let provider = Arc::new(FixtureProvider { path: fixture_path(), live_path: None });
    let syncer = Syncer::new(Arc::new(store), provider, 600);
    syncer.run(false).await.unwrap();

    // Simulate legacy Pass 1 row with status='done', completed_reason='finished' directly in articles table
    let id = {
        let list_bytes = syncer.store.list_json(&Default::default()).unwrap();
        let v: Value = serde_json::from_slice(&list_bytes).unwrap();
        v["items"][0]["id"].as_str().unwrap().to_string()
    };
    syncer
        .store
        .with_conn(|conn| {
            conn.execute(
                "UPDATE articles SET status='done', completed_reason='finished', completed_at='2026-12-26T00:00:00Z', scroll_progress=0.5 WHERE id=?1",
                [&id],
            )
            .map_err(|e| e.to_string())?;
            Ok(())
        })
        .unwrap();

    // Reopen writes NULLs to article_progress
    let reopened = syncer.store.reopen(&id, chrono::Utc::now()).unwrap().unwrap();
    assert_eq!(reopened.status, "reading");
    assert!(reopened.completed_reason.is_none());
    assert!(reopened.completed_at.is_none());

    // Reload index (as happens on sync or restart): must NOT fall back to old articles.completed_reason!
    syncer.store.reload_index().unwrap();
    let detail_bytes = syncer.store.get_detail_json(&id).unwrap().unwrap();
    let d: Value = serde_json::from_slice(&detail_bytes).unwrap();
    assert_eq!(d["status"], "reading");
    assert!(d["completed_reason"].is_null());
    assert!(d["completed_at"].is_null());
}

#[tokio::test]
async fn test_p0_1_xapi_single_use_refresh_rotation_and_persistence() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("xapi.db").to_string_lossy().to_string();
    let store = Arc::new(Store::open(&db_path).unwrap());

    let token_calls = Arc::new(AtomicUsize::new(0));
    let tc = Arc::clone(&token_calls);

    let mock_app = Router::new()
        .route(
            "/2/oauth2/token",
            post(move || {
                let tc = Arc::clone(&tc);
                async move {
                    let n = tc.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        (
                            StatusCode::OK,
                            r#"{"access_token":"new-access-2","refresh_token":"new-refresh-2"}"#,
                        )
                    } else {
                        (StatusCode::BAD_REQUEST, r#"{"error":"invalid_grant"}"#)
                    }
                }
            }),
        )
        .route(
            "/2/users/u1/bookmarks/folders/f1",
            get(|headers: axum::http::HeaderMap| async move {
                let auth = headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if auth == "Bearer new-access-2" {
                    (
                        StatusCode::OK,
                        r#"{"data":[{"id":"101"}],"meta":{"result_count":1}}"#,
                    )
                } else {
                    (StatusCode::UNAUTHORIZED, r#"{"title":"Unauthorized"}"#)
                }
            }),
        )
        .route(
            "/2/tweets",
            get(|| async move {
                (
                    StatusCode::OK,
                    r#"{"data":[{"id":"101","text":"Hello &amp; world","created_at":"2026-12-27T10:00:00Z","author_id":"a1","lang":"en"}],"includes":{"users":[{"id":"a1","name":"Alice","username":"alice"}]}}"#,
                )
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, mock_app).await.unwrap();
    });

    let origin = token_origin("old-refresh-1");
    let store_s = Arc::clone(&store);
    let origin_s = origin.clone();
    let saver = Arc::new(move |a: &str, r: &str| store_s.save_x_tokens(&origin_s, a, r));

    let x = XApiProvider::new(
        format!("http://{addr}"),
        "u1".into(),
        "f1".into(),
        "expired-access-1".into(),
        "old-refresh-1".into(),
        "cid".into(),
        "csec".into(),
        Some(saver),
    )
    .unwrap();

    let snap = x.fetch(&HashMap::new(), false).await.expect("fetch after refresh");
    assert_eq!(snap.items.len(), 1);
    assert_eq!(snap.items[0].body_text, "Hello & world");
    assert_eq!(token_calls.load(Ordering::SeqCst), 1);

    x.quiesce().await;
    let saved = store.x_tokens(&origin).expect("rotated tokens persisted");
    assert_eq!(saved.0, "new-access-2");
    assert_eq!(saved.1, "new-refresh-2");
}


// ---------------------------------------------------------------- webhook + seed push

use crate::server::{SyncConfig, hmac_sha256, folio_signature};

#[test]
fn test_stripe_style_hmac_signature() {
    // RFC 4231 test vectors
    assert_eq!(
        hex::encode(hmac_sha256(&[0x0b; 20], b"Hi There")),
        "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
    );
    assert_eq!(
        hex::encode(hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
        "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
    );
    // Key longer than the 64-byte block
    assert_eq!(
        hex::encode(hmac_sha256(
            &[0xaa; 131],
            b"Test Using Larger Than Block-Size Key - Hash Key First"
        )),
        "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
    );
    let body = br#"{"source":"folio","folder_id":"1000000000000000001","triggered_at":1798460000}"#;
    let sig = folio_signature(b"secret", 1798460000, body);
    let mut payload = b"1798460000.".to_vec();
    payload.extend_from_slice(body);
    let expect = format!("t=1798460000,v1={}", hex::encode(hmac_sha256(b"secret", &payload)));
    assert_eq!(sig, expect);
    assert!(sig.starts_with("t=1798460000,v1="));
    let hexpart = sig.rsplit("v1=").next().unwrap();
    assert_eq!(hexpart.len(), 64);
    assert!(hexpart.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)));
}

async fn build_app_with(
    dir: &TempDir,
    cfg: SyncConfig,
) -> (Router, Arc<Store>) {
    let db_path = dir.path().join("x-to-read.db").to_string_lossy().to_string();
    let store = Arc::new(Store::open(&db_path).expect("open store"));
    let provider = Arc::new(FixtureProvider {
        path: fixture_path(),
        live_path: Some(cfg.live_seed_path.clone()),
    });
    let syncer = Arc::new(Syncer::new(Arc::clone(&store), provider, 600));
    syncer.run(false).await.expect("initial seed sync");
    let state = AppState::new(Arc::clone(&store), syncer, None, None, vec![], vec![])
        .expect("app state")
        .with_sync_config(cfg);
    (build_router(state), store)
}

#[tokio::test]
async fn test_seed_push_auth_and_preserves_done_state() {
    let dir = TempDir::new().unwrap();
    let live = dir.path().join("to-read-live-seed.json");

    // Not configured => 503
    let (app, _) = build_app_with(
        &dir,
        SyncConfig { live_seed_path: live.clone(), ..Default::default() },
    )
    .await;
    let seed = std::fs::read_to_string(fixture_path()).unwrap();
    let (st, _) = req_json(&app, Method::POST, "/api/sync/seed", Some(&seed), &[]).await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);

    let dir = TempDir::new().unwrap();
    let live = dir.path().join("to-read-live-seed.json");
    let (app, store) = build_app_with(
        &dir,
        SyncConfig {
            push_token: "push-token-123".into(),
            live_seed_path: live.clone(),
            ..Default::default()
        },
    )
    .await;

    // Mark one article done and another as reading with progress.
    let (_, list) = req_json(&app, Method::GET, "/api/articles?status=all&limit=500", None, &[]).await;
    let items = list["items"].as_array().unwrap().clone();
    let before_total = items.len();
    let done_id = items[0]["id"].as_str().unwrap().to_string();
    let reading_id = items[1]["id"].as_str().unwrap().to_string();
    let (st, _) = req_json(
        &app,
        Method::PATCH,
        &format!("/api/articles/{done_id}/progress"),
        Some(r#"{"scroll_progress": 0.99}"#),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = req_json(
        &app,
        Method::PATCH,
        &format!("/api/articles/{reading_id}/progress"),
        Some(r#"{"scroll_progress": 0.4, "scroll_y": 900}"#),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Auth rejections
    let (st, _) = req_json(&app, Method::POST, "/api/sync/seed", Some(&seed), &[]).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _) = req_json(
        &app,
        Method::POST,
        "/api/sync/seed",
        Some(&seed),
        &[("authorization", "Bearer wrong-token")],
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _) = req_json(
        &app,
        Method::POST,
        "/api/sync/seed",
        Some(&seed),
        &[("authorization", "Bearer push-token-1234")],
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert!(!live.exists(), "rejected pushes must not write the seed");

    // Invalid JSON with valid token => 400
    let (st, _) = req_json(
        &app,
        Method::POST,
        "/api/sync/seed",
        Some("{not json"),
        &[("authorization", "Bearer push-token-123")],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Build a new seed: fixture items + one new article.
    let mut doc: Value = serde_json::from_str(&seed).unwrap();
    let mut new_item = doc["items"][0].clone();
    new_item["id"] = Value::String("1999999999999999999".into());
    new_item["title"] = Value::String("Brand New Bookmark".into());
    new_item["source_url"] = Value::String("https://x.com/someone/status/1999999999999999999".into());
    doc["items"].as_array_mut().unwrap().push(new_item);
    let pushed = serde_json::to_string(&doc).unwrap();

    let (st, rep) = req_json(
        &app,
        Method::POST,
        "/api/sync/seed",
        Some(&pushed),
        &[("authorization", "bearer push-token-123")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{rep}");
    assert_eq!(rep["added"], 1, "{rep}");
    assert_eq!(rep["seed_items"], before_total + 1);
    assert!(live.is_file());
    assert_eq!(std::fs::read_to_string(&live).unwrap(), pushed);
    // No leftover temp files
    let leftovers: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty());

    let (_, list) = req_json(&app, Method::GET, "/api/articles?status=all&limit=500", None, &[]).await;
    let items = list["items"].as_array().unwrap();
    assert_eq!(items.len(), before_total + 1);
    let done = items.iter().find(|a| a["id"] == done_id.as_str()).unwrap();
    assert_eq!(done["status"], "done");
    let reading = items.iter().find(|a| a["id"] == reading_id.as_str()).unwrap();
    assert_eq!(reading["status"], "reading");

    // Pushing the same seed again: nothing added, state intact.
    let (st, rep) = req_json(
        &app,
        Method::POST,
        "/api/sync/seed",
        Some(&pushed),
        &[("Authorization", "Bearer push-token-123")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(rep["added"], 0);

    // Simulated restart: a fresh provider with the same live path reads the pushed seed.
    let p = FixtureProvider { path: fixture_path(), live_path: Some(live.clone()) };
    assert_eq!(p.effective_path(), live);
    let snap = p.fetch(&HashMap::new(), true).await.unwrap();
    assert!(snap.ids.contains(&"1999999999999999999".to_string()));
    assert_eq!(snap.ids.len(), before_total + 1 + snap.unavailable.len());
    let _ = store;
}

/// Tiny HTTP/1.1 receiver standing in for the webhook endpoint.
async fn fake_webhook(
    status_line: &'static str,
) -> (String, Arc<std::sync::Mutex<Vec<(String, String)>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen2 = Arc::clone(&seen);
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { break };
            let seen3 = Arc::clone(&seen2);
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                loop {
                    let n = sock.read(&mut tmp).await.unwrap_or(0);
                    if n == 0 { break; }
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..pos]).to_string();
                        let len: usize = head
                            .lines()
                            .find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                if k.eq_ignore_ascii_case("content-length") { v.trim().parse().ok() } else { None }
                            })
                            .unwrap_or(0);
                        if buf.len() >= pos + 4 + len {
                            let body = String::from_utf8_lossy(&buf[pos + 4..pos + 4 + len]).to_string();
                            let sig = head
                                .lines()
                                .find_map(|l| {
                                    let (k, v) = l.split_once(':')?;
                                    if k.eq_ignore_ascii_case("x-folio-signature") { Some(v.trim().to_string()) } else { None }
                                })
                                .unwrap_or_default();
                            seen3.lock().unwrap().push((sig, body));
                            break;
                        }
                    }
                }
                let resp = format!("{status_line}\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok");
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    (format!("http://{addr}/hook"), seen)
}

#[tokio::test]
async fn test_sync_webhook_mode_cooldown_and_local_bypass() {
    let (url, seen) = fake_webhook("HTTP/1.1 200 OK").await;
    let dir = TempDir::new().unwrap();
    let live = dir.path().join("to-read-live-seed.json");
    let (app, _) = build_app_with(
        &dir,
        SyncConfig {
            webhook_url: url,
            webhook_secret: "whsec-test".into(),
            live_seed_path: live,
            ..Default::default()
        },
    )
    .await;
    let (_, health0) = req_json(&app, Method::GET, "/api/health", None, &[]).await;
    assert!(health0.get("last_synced_at").is_some());

    let (st, r1) = req_json(&app, Method::POST, "/api/sync", Some(r#"{"full":false}"#), &[]).await;
    assert_eq!(st, StatusCode::OK, "{r1}");
    assert_eq!(r1["mode"], "webhook");
    assert_eq!(r1["triggered"], true);
    assert_eq!(r1["cooldown_sec"], 20);
    assert_eq!(r1["last_synced_at"], health0["last_synced_at"]);

    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    {
        let got = seen.lock().unwrap();
        assert_eq!(got.len(), 1);
        let (sig, body) = &got[0];
        let v: Value = serde_json::from_str(body).unwrap();
        assert_eq!(v["source"], "folio");
        assert_eq!(v["folder_id"], "1000000000000000001");
        let t = v["triggered_at"].as_i64().unwrap();
        assert_eq!(sig, &folio_signature(b"whsec-test", t, body.as_bytes()));
        assert!(sig.starts_with(&format!("t={t},v1=")));
    }

    // Double tap within 20 s => cooldown, no second webhook.
    let (st, r2) = req_json(&app, Method::POST, "/api/sync", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(r2["mode"], "webhook");
    assert_eq!(r2["triggered"], false);
    assert_eq!(r2["cooldown"], true);
    let retry = r2["retry_after_sec"].as_u64().unwrap();
    assert!(retry >= 1 && retry <= 20, "{r2}");
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(seen.lock().unwrap().len(), 1);

    // ?local=1 bypasses the webhook and runs the local sync.
    let (st, r3) = req_json(&app, Method::POST, "/api/sync?local=1", Some(r#"{"full":false}"#), &[]).await;
    assert_eq!(st, StatusCode::OK, "{r3}");
    assert!(r3.get("mode").is_none(), "{r3}");
    assert_eq!(r3["ok"], true);
    assert!(r3["finished_at"].is_string());
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn test_sync_webhook_failure_returns_502_and_no_webhook_means_local() {
    let (url, _) = fake_webhook("HTTP/1.1 500 Internal Server Error").await;
    let dir = TempDir::new().unwrap();
    let (app, _) = build_app_with(
        &dir,
        SyncConfig {
            webhook_url: url,
            webhook_secret: "whsec-test".into(),
            live_seed_path: dir.path().join("to-read-live-seed.json"),
            ..Default::default()
        },
    )
    .await;
    let (st, r) = req_json(&app, Method::POST, "/api/sync", None, &[]).await;
    assert_eq!(st, StatusCode::BAD_GATEWAY, "{r}");
    // Failure releases cooldown, so retry is attempted again (and fails again).
    let (st, _) = req_json(&app, Method::POST, "/api/sync", None, &[]).await;
    assert_eq!(st, StatusCode::BAD_GATEWAY);

    // No webhook configured => local sync.
    let dir2 = TempDir::new().unwrap();
    let (app2, _) = build_app_with(&dir2, SyncConfig::default()).await;
    let (st, r) = req_json(&app2, Method::POST, "/api/sync", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert!(r.get("mode").is_none());
    assert_eq!(r["ok"], true);
}

#[tokio::test]
async fn test_cors_headers_empty_seed_and_etag() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("index.html"), "<html>folio shell asset body padding for gzip threshold ....................</html>").unwrap();
    let (app, _, _) = make_app(
        ":memory:",
        Some(dir.path().to_path_buf()),
        None,
        vec![],
        vec![],
    )
    .await;

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/health")
                .header("Origin", "https://evil.example")
                .header("Host", "localhost:8789")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(resp.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN).is_none());
    assert_eq!(
        resp.headers().get(header::X_CONTENT_TYPE_OPTIONS).unwrap(),
        "nosniff"
    );
    assert_eq!(resp.headers().get(header::X_FRAME_OPTIONS).unwrap(), "DENY");
    assert!(resp.headers().get(header::CONTENT_SECURITY_POLICY).is_some());

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/health")
                .header("Origin", "http://localhost:8789")
                .header("Host", "localhost:8789")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        resp.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN).unwrap(),
        "http://localhost:8789"
    );

    let live = dir.path().join("live.json");
    let (app_seed, _) = build_app_with(
        &dir,
        SyncConfig {
            push_token: "push-token-123".into(),
            live_seed_path: live,
            ..Default::default()
        },
    )
    .await;
    let (st, _) = req_json(
        &app_seed,
        Method::POST,
        "/api/sync/seed",
        Some("{}"),
        &[("Authorization", "Bearer push-token-123")],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = req_json(
        &app_seed,
        Method::POST,
        "/api/sync/seed",
        Some(r#"{"items":[]}"#),
        &[("Authorization", "Bearer push-token-123")],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let first = app
        .clone()
        .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(first.status(), StatusCode::OK);
    let etag = first.headers().get(header::ETAG).unwrap().clone();
    let second = app
        .oneshot(
            Request::builder()
                .uri("/")
                .header(header::IF_NONE_MATCH, etag)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(second.status(), StatusCode::NOT_MODIFIED);
}

#[tokio::test]
async fn test_seed_push_refreshes_known_articles_and_rejects_private_media() {
    let dir = TempDir::new().unwrap();
    let live = dir.path().join("to-read-live-seed.json");
    let (app, _) = build_app_with(
        &dir,
        SyncConfig {
            push_token: "push-token-123".into(),
            live_seed_path: live,
            ..Default::default()
        },
    )
    .await;
    let (_, list) = req_json(&app, Method::GET, "/api/articles?limit=1", None, &[]).await;
    let id = list["items"][0]["id"].as_str().unwrap().to_string();
    let mut seed: Value = serde_json::from_str(&std::fs::read_to_string(fixture_path()).unwrap()).unwrap();
    for item in seed["items"].as_array_mut().unwrap() {
        if item["id"] == id {
            item["title"] = Value::String("Corrected title from seed".into());
        }
    }
    let (st, body) = req_json(
        &app,
        Method::POST,
        "/api/sync/seed",
        Some(&seed.to_string()),
        &[("Authorization", "Bearer push-token-123")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let (st, detail) = req_json(&app, Method::GET, &format!("/api/articles/{id}"), None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(detail["title"], "Corrected title from seed");

    let (st, _) = req_json(
        &app,
        Method::GET,
        "/api/media?url=http://127.0.0.1/secret.png",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_GATEWAY);

    let (st, _) = req_json(
        &app,
        Method::PATCH,
        &format!("/api/articles/{id}/progress"),
        Some(r#"{"scroll_progress":0.4,"updated_at":"2099-01-01T00:00:00Z"}"#),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, stale) = req_json(
        &app,
        Method::PATCH,
        &format!("/api/articles/{id}/progress"),
        Some(r#"{"scroll_progress":0.1,"updated_at":"2000-01-01T00:00:00Z"}"#),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!((stale["scroll_progress"].as_f64().unwrap() - 0.4).abs() < 0.001);

    let (st, queued) = req_json(
        &app,
        Method::PATCH,
        &format!("/api/articles/{id}/queue"),
        Some(r#"{"pinned":true,"dismissed":false}"#),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{queued}");
    assert_eq!(queued["pinned"], true);
}
