use crate::archive::{ArchiveQueue, MockArchiver};
use crate::models::{ProgressPatch, plex_filename};
use crate::provider::{FixtureProvider, Provider, XApiProvider, make_title};
use crate::server::{AppState, build_router};
use crate::store::{Store, token_origin};
use crate::sync::Syncer;
use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use axum::routing::{get, post};
use chrono::Utc;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tempfile::TempDir;
use tower::ServiceExt;

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/to-watch.fixture.json")
}

struct TestEnv {
    _tmp: TempDir,
    db_path: String,
    store: Arc<Store>,
    syncer: Arc<Syncer>,
    queue: Arc<ArchiveQueue>,
    router: Router,
}

fn setup(
    with_static: bool,
    api_token: Option<String>,
    enable_mock_archiver: bool,
    fail_ids: Vec<String>,
) -> TestEnv {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("reel.db").to_string_lossy().to_string();
    let store = Arc::new(Store::open(&db_path).unwrap());
    let provider: Arc<dyn Provider> = Arc::new(FixtureProvider {
        path: fixture_path(),
    });
    let syncer = Arc::new(Syncer::new(Arc::clone(&store), provider));
    let queue = if enable_mock_archiver {
        let dir = tmp.path().join("plex");
        let arch = Arc::new(MockArchiver {
            delay: Duration::from_millis(10),
            fail_ids,
        });
        ArchiveQueue::new(Arc::clone(&store), Some(arch), Some(dir)).unwrap()
    } else {
        ArchiveQueue::disabled(Arc::clone(&store))
    };

    let static_dir = if with_static {
        let sdir = tmp.path().join("static");
        std::fs::create_dir_all(sdir.join("media")).unwrap();
        std::fs::create_dir_all(sdir.join("api")).unwrap();
        std::fs::write(sdir.join("index.html"), "<!doctype html><html><body>Reel</body></html>")
            .unwrap();
        std::fs::write(sdir.join("api/health"), "static-decoy").unwrap();
        std::fs::write(sdir.join("media/sample.mp4"), b"0123456789abcdefghij").unwrap();
        Some(sdir)
    } else {
        None
    };

    let state = AppState::new(
        Arc::clone(&store),
        Arc::clone(&syncer),
        Arc::clone(&queue),
        static_dir,
        api_token,
        vec![],
        vec![],
    )
    .unwrap();
    let router = build_router(state);
    TestEnv {
        _tmp: tmp,
        db_path,
        store,
        syncer,
        queue,
        router,
    }
}

async fn req_json(router: &Router, req: Request<Body>) -> (StatusCode, Value) {
    let resp = router.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 4 << 20)
        .await
        .unwrap();
    let val: Value = serde_json::from_slice(&bytes).unwrap_or(json!({ "raw": String::from_utf8_lossy(&bytes) }));
    (status, val)
}

#[test]
fn unit_title_and_plex_filename() {
    assert_eq!(
        make_title("Hello &amp; world https://t.co/abc123\nSecond line", "alice"),
        "Hello & world"
    );
    assert_eq!(make_title("https://t.co/onlylink", "alice"), "Video by @alice");
    let long = "a".repeat(200);
    let t = make_title(&long, "bob");
    assert_eq!(t.chars().count(), 140);
    assert!(t.ends_with('…'));

    assert_eq!(
        plex_filename("2026-12-25T18:35:06Z", "user-name.1_2!", "1900100000000000001"),
        "2026-12-25_username1_2_1900100000000000001.mp4"
    );
    assert_eq!(plex_filename("bad", "!!!", "42"), "0000-00-00_unknown_42.mp4");
}

#[tokio::test]
async fn contract_sync_list_detail_progress_watched_reopen_history_stats() {
    let env = setup(true, None, false, vec![]);

    // Health
    let (st, j) = req_json(
        &env.router,
        Request::builder().uri("/api/health").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(j["status"], "ok");
    assert_eq!(j["impl"], "rust");
    assert_eq!(j["archiver"], "off");

    // First sync
    let (st, s1) = req_json(
        &env.router,
        Request::builder()
            .method(Method::POST)
            .uri("/api/sync")
            .body(Body::from(r#"{"full":false}"#))
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(s1["ok"], true);
    let added = s1["added"].as_u64().unwrap();
    assert!(added >= 10, "expected fixture videos, got {added}");
    assert!(!s1["skipped_no_video"].as_array().unwrap().is_empty());

    // Second sync is idempotent
    let (st, s2) = req_json(
        &env.router,
        Request::builder()
            .method(Method::POST)
            .uri("/api/sync")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(s2["added"], 0);

    // List videos + quoted_post presence
    let (st, list) = req_json(
        &env.router,
        Request::builder()
            .uri("/api/videos?status=all&sort=published_at&order=desc&limit=500")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let items = list["items"].as_array().unwrap();
    assert_eq!(items.len() as u64, added);
    assert!(items.iter().any(|v| v["video_source"] == "quoted_post"));

    let first_id = items[0]["id"].as_str().unwrap().to_string();

    // Detail + prev/next + sorted variants
    let (st, det) = req_json(
        &env.router,
        Request::builder()
            .uri(format!("/api/videos/{first_id}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(det["prev_id"].is_null());
    assert!(det["next_id"].is_string());
    let variants = det["variants"].as_array().unwrap();
    assert!(!variants.is_empty());
    assert_eq!(variants[0]["content_type"], "video/mp4");

    // Progress: unread -> in_progress
    let (st, p1) = req_json(
        &env.router,
        Request::builder()
            .method(Method::PATCH)
            .uri(format!("/api/videos/{first_id}/progress"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"current_time_sec": 30.5, "duration_sec": 100.0}"#))
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(p1["status"], "in_progress");
    assert_eq!(p1["auto_completed"], false);
    assert_eq!(p1["current_time_sec"], 30.5);
    assert_eq!(p1["progress"], 0.305);

    // Progress: auto-complete at >= 0.95
    let (st, p2) = req_json(
        &env.router,
        Request::builder()
            .method(Method::PATCH)
            .uri(format!("/api/videos/{first_id}/progress"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"progress": 0.96}"#))
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(p2["status"], "watched");
    assert_eq!(p2["completed_reason"], "finished");
    assert_eq!(p2["auto_completed"], true);

    // Rewinding a watched video keeps it watched
    let (st, p3) = req_json(
        &env.router,
        Request::builder()
            .method(Method::PATCH)
            .uri(format!("/api/videos/{first_id}/progress"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"current_time_sec": 10.0}"#))
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(p3["status"], "watched");
    assert_eq!(p3["current_time_sec"], 10.0);

    // Reopen moves watched -> in_progress (since current_time_sec = 10.0)
    let (st, ro) = req_json(
        &env.router,
        Request::builder()
            .method(Method::POST)
            .uri(format!("/api/videos/{first_id}/reopen"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ro["status"], "in_progress");
    assert!(ro["completed_reason"].is_null());

    // Mark watched explicitly
    let (st, mw) = req_json(
        &env.router,
        Request::builder()
            .method(Method::POST)
            .uri(format!("/api/videos/{first_id}/watched"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"reason":"marked_watched"}"#))
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mw["status"], "watched");
    assert_eq!(mw["completed_reason"], "marked_watched");

    // History + Stats
    let (st, hist) = req_json(
        &env.router,
        Request::builder().uri("/api/history").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hist["total"], 1);

    let (st, stats) = req_json(
        &env.router,
        Request::builder().uri("/api/stats").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(stats["watched"], 1);
    assert_eq!(stats["marked_watched"], 1);

    // Archiver disabled -> 503
    let (st, ar) = req_json(
        &env.router,
        Request::builder()
            .method(Method::POST)
            .uri(format!("/api/videos/{first_id}/archive-plex"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(ar["error"]["code"], "archive_unavailable");

    // Oversized ?q= rejected
    let big_q = "x".repeat(300);
    let (st, _) = req_json(
        &env.router,
        Request::builder()
            .uri(format!("/api/videos?q={big_q}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn plex_archive_queue_and_range_streaming() {
    let env = setup(false, None, true, vec![]);
    env.syncer.run(false).await.unwrap();
    let id = env
        .store
        .list(&crate::models::ListQuery {
            status: "all".into(),
            plex_status: "all".into(),
            sort: "published_at".into(),
            order: "desc".into(),
            limit: 1,
            offset: 0,
            q: String::new(),
        })
        .0[0]
        .id
        .clone();

    let (st, j) = req_json(
        &env.router,
        Request::builder()
            .method(Method::POST)
            .uri(format!("/api/videos/{id}/archive-plex"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    assert_eq!(j["plex_status"], "queued");

    // Wait for mock archiver
    let mut saved = false;
    for _ in 0..50 {
        let (_, pj) = req_json(
            &env.router,
            Request::builder()
                .uri(format!("/api/videos/{id}/plex"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        if pj["plex_status"] == "saved" {
            saved = true;
            assert!(pj["plex_bytes"].as_i64().unwrap() > 0);
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(saved, "expected mock archiver to finish");

    // Second archive call is idempotent 200 OK
    let (st, _) = req_json(
        &env.router,
        Request::builder()
            .method(Method::POST)
            .uri(format!("/api/videos/{id}/archive-plex"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Range request on archived local file
    let resp = env
        .router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/videos/{id}/plex/file"))
                .header(header::RANGE, "bytes=0-7")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
    assert!(resp.headers().get(header::CONTENT_RANGE).is_some());
    let body = axum::body::to_bytes(resp.into_body(), 1024).await.unwrap();
    assert_eq!(body.len(), 8);

    env.queue.shutdown().await;
}

#[tokio::test]
async fn static_range_and_security_hardening() {
    let env = setup(true, Some("secret-tok-123".into()), false, vec![]);

    // /api/health wins over static /api/health decoy & needs no auth
    let (st, j) = req_json(
        &env.router,
        Request::builder().uri("/api/health").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(j["status"], "ok");

    // Auth required on /api/videos
    let (st, _) = req_json(
        &env.router,
        Request::builder().uri("/api/videos").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    let (st, _) = req_json(
        &env.router,
        Request::builder()
            .uri("/api/videos")
            .header(header::AUTHORIZATION, "Bearer secret-tok-123")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Static Range 206 + 416 + traversal block
    let r206 = env
        .router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/media/sample.mp4")
                .header(header::RANGE, "bytes=4-9")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r206.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        r206.headers().get(header::CONTENT_RANGE).unwrap(),
        "bytes 4-9/20"
    );
    let b = axum::body::to_bytes(r206.into_body(), 1024).await.unwrap();
    assert_eq!(&b[..], b"456789");

    let r416 = env
        .router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/media/sample.mp4")
                .header(header::RANGE, "bytes=999-1000")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r416.status(), StatusCode::RANGE_NOT_SATISFIABLE);

    let trav = env
        .router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/../etc/passwd")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(trav.status(), StatusCode::NOT_FOUND);

    // Cross-origin write protection when API_TOKEN is unset
    let env2 = setup(false, None, false, vec![]);
    let (st, _) = req_json(
        &env2.router,
        Request::builder()
            .method(Method::POST)
            .uri("/api/sync")
            .header("sec-fetch-site", "cross-site")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn concurrency_and_restart_persistence() {
    let env = setup(false, None, false, vec![]);
    env.syncer.run(false).await.unwrap();
    let id = env.store.list(&crate::models::ListQuery {
        status: "all".into(),
        plex_status: "all".into(),
        sort: "published_at".into(),
        order: "desc".into(),
        limit: 1,
        offset: 0,
        q: String::new(),
    }).0[0].id.clone();

    // Concurrent progress saves
    let mut handles = Vec::new();
    for i in 1..=12u32 {
        let store = Arc::clone(&env.store);
        let vid = id.clone();
        handles.push(tokio::spawn(async move {
            store
                .save_progress(
                    &vid,
                    &ProgressPatch {
                        current_time_sec: Some(i as f64 * 5.0),
                        duration_sec: Some(200.0),
                        progress: None,
                        updated_at: None,
                    },
                    Utc::now(),
                )
                .unwrap()
        }));
    }
    for h in handles {
        h.await.unwrap();
    }
    env.store.checkpoint_wal().unwrap();
    assert!(Store::open(&env.db_path).is_err());

    let path = env.db_path.clone();
    let TestEnv { _tmp, store, syncer, queue, router, .. } = env;
    drop(store);
    drop(syncer);
    drop(queue);
    drop(router);
    let reopened = Store::open(&path).unwrap();
    let _keep_tmp = _tmp;
    let v = reopened.get(&id).unwrap();
    assert_eq!(v.status, "in_progress");
    assert_eq!(v.max_time_sec, 60.0);
    assert_eq!(v.duration_sec, 200.0);
}

#[tokio::test]
async fn xapi_oauth_refresh_and_429_retry() {
    let folder_calls = Arc::new(AtomicUsize::new(0));
    let refresh_calls = Arc::new(AtomicUsize::new(0));
    let fc = Arc::clone(&folder_calls);
    let rc = Arc::clone(&refresh_calls);

    let mock_x = Router::new()
        .route(
            "/2/oauth2/token",
            post(move || {
                let rc = Arc::clone(&rc);
                async move {
                    rc.fetch_add(1, Ordering::SeqCst);
                    jb(json!({
                        "access_token": "fresh-access-token",
                        "refresh_token": "fresh-refresh-token"
                    }))
                }
            }),
        )
        .route(
            "/2/users/1000000001/bookmarks/folders/1000000000000000002",
            get(move |req: Request<Body>| {
                let fc = Arc::clone(&fc);
                async move {
                    let n = fc.fetch_add(1, Ordering::SeqCst);
                    let auth = req
                        .headers()
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if auth == "Bearer expired-token" {
                        return (StatusCode::UNAUTHORIZED, jb(json!({"title":"Unauthorized"}))).into_response();
                    }
                    if n == 1 {
                        return (
                            StatusCode::TOO_MANY_REQUESTS,
                            [(header::RETRY_AFTER, "1")],
                            jb(json!({"title":"Too Many Requests"})),
                        )
                            .into_response();
                    }
                    (
                        StatusCode::OK,
                        jb(json!({
                            "data": [{"id": "999111222"}]
                        })),
                    )
                        .into_response()
                }
            }),
        )
        .route(
            "/2/tweets",
            get(|| async {
                jb(json!({
                    "data": [{
                        "id": "999111222",
                        "author_id": "u1",
                        "created_at": "2026-12-26T10:00:00.000Z",
                        "text": "Live X video test https://t.co/xyz",
                        "lang": "en",
                        "attachments": {"media_keys": ["13_1"]}
                    }],
                    "includes": {
                        "users": [{"id": "u1", "name": "Test User", "username": "testuser"}],
                        "media": [{
                            "media_key": "13_1",
                            "type": "video",
                            "duration_ms": 45000,
                            "width": 1920,
                            "height": 1080,
                            "preview_image_url": "https://pbs.twimg.com/media/test.jpg",
                            "variants": [
                                {"bit_rate": 2176000, "content_type": "video/mp4", "url": "https://video.twimg.com/vid/1920x1080/hi.mp4"},
                                {"bit_rate": 832000, "content_type": "video/mp4", "url": "https://video.twimg.com/vid/640x360/lo.mp4"}
                            ]
                        }]
                    }
                }))
            }),
        );

    use axum::response::IntoResponse;
    fn jb(v: Value) -> ([(header::HeaderName, &'static str); 1], String) { ([(header::CONTENT_TYPE, "application/json")], v.to_string()) }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, mock_x).await;
    });

    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("xapi.db").to_string_lossy().to_string();
    let store = Arc::new(Store::open(&db_path).unwrap());
    let origin = token_origin("init-refresh");
    let store_s = Arc::clone(&store);
    let orig_s = origin.clone();
    let saver = Arc::new(move |a: &str, r: &str| store_s.save_x_tokens(&orig_s, a, r));

    let provider = Arc::new(
        XApiProvider::new(
            format!("http://{addr}"),
            "1000000001".into(),
            "1000000000000000002".into(),
            "To watch".into(),
            "expired-token".into(),
            "init-refresh".into(),
            "cid".into(),
            "csec".into(),
            Some(saver),
        )
        .unwrap(),
    );

    let syncer = Syncer::new(Arc::clone(&store), provider);
    let res = syncer.run(false).await.unwrap();
    assert_eq!(res.added, 1);
    assert_eq!(refresh_calls.load(Ordering::SeqCst), 1);
    let (saved_a, saved_r) = store.x_tokens(&origin).unwrap();
    assert_eq!(saved_a, "fresh-access-token");
    assert_eq!(saved_r, "fresh-refresh-token");
}

// ---------------------------------------------------------------- webhook sync + seed push

#[test]
fn hmac_sha256_rfc4231_vectors_and_signature_format() {
    use crate::server::{hmac_sha256, webhook_signature};
    // RFC 4231 test case 1
    let mac = hmac_sha256(&[0x0b; 20], b"Hi There");
    assert_eq!(hex::encode(mac), "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7");
    // RFC 4231 test case 2
    let mac = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
    assert_eq!(hex::encode(mac), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
    // RFC 4231 test case 6 (key longer than block size)
    let mac = hmac_sha256(&[0xaa; 131], b"Test Using Larger Than Block-Size Key - Hash Key First");
    assert_eq!(hex::encode(mac), "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54");

    let sig = webhook_signature("secret", 1700000000, br#"{"a":1}"#);
    let expect = hex::encode(hmac_sha256(b"secret", br#"1700000000.{"a":1}"#));
    assert_eq!(sig, format!("t=1700000000,v1={expect}"));
}

struct HookEnv {
    _tmp: TempDir,
    seed_path: PathBuf,
    store: Arc<Store>,
    router: Router,
}

fn setup_hook(cfg: crate::server::SyncConfig, seed_path: PathBuf) -> HookEnv {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("reel.db").to_string_lossy().to_string();
    let store = Arc::new(Store::open(&db_path).unwrap());
    let provider: Arc<dyn Provider> = Arc::new(FixtureProvider { path: seed_path.clone() });
    let syncer = Arc::new(Syncer::new(Arc::clone(&store), provider));
    let queue = ArchiveQueue::disabled(Arc::clone(&store));
    let state = AppState::new_with_sync(
        Arc::clone(&store),
        syncer,
        queue,
        None,
        None,
        vec![],
        vec![],
        cfg,
    )
    .unwrap();
    HookEnv { _tmp: tmp, seed_path, store, router: build_router(state) }
}

fn copy_fixture(dir: &TempDir, name: &str) -> PathBuf {
    let p = dir.path().join(name);
    std::fs::copy(fixture_path(), &p).unwrap();
    p
}

async fn req_with(
    router: &Router,
    method: Method,
    uri: &str,
    auth: Option<&str>,
    body: Vec<u8>,
) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(a) = auth {
        b = b.header(header::AUTHORIZATION, format!("Bearer {a}"));
    }
    req_json(router, b.body(Body::from(body)).unwrap()).await
}

#[tokio::test]
async fn seed_push_auth_validation_and_persistence() {
    let dir = TempDir::new().unwrap();
    let seed = copy_fixture(&dir, "seed.json");
    let env = setup_hook(
        crate::server::SyncConfig {
            push_token: Some("push-token-123".into()),
            seed_path: Some(seed.clone()),
            ..Default::default()
        },
        seed.clone(),
    );
    let (st, _) = req_with(&env.router, Method::POST, "/api/sync?local=1", None, vec![]).await;
    assert_eq!(st, StatusCode::OK);
    let before = env.store.count();
    assert!(before > 0);

    // Record user state on one video.
    let (_, list) = req_with(&env.router, Method::GET, "/api/videos?status=all&limit=500", None, vec![]).await;
    let vid = list["items"][0]["id"].as_str().unwrap().to_string();
    let (st, _) = req_json(
        &env.router,
        Request::builder()
            .method(Method::PATCH)
            .uri(format!("/api/videos/{vid}/progress"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"current_time_sec": 7.5}"#))
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (_, d_before) = req_with(&env.router, Method::GET, &format!("/api/videos/{vid}"), None, vec![]).await;

    let live = std::fs::read(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/to-watch.live.json")).unwrap();

    // No token / wrong token -> 401, seed untouched.
    let orig = std::fs::read(&seed).unwrap();
    let (st, _) = req_with(&env.router, Method::POST, "/api/sync/seed", None, live.clone()).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _) = req_with(&env.router, Method::POST, "/api/sync/seed", Some("wrong"), live.clone()).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert_eq!(std::fs::read(&seed).unwrap(), orig);

    // Invalid JSON -> 400, seed untouched.
    let (st, _) = req_with(&env.router, Method::POST, "/api/sync/seed", Some("push-token-123"), b"not json".to_vec()).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = req_with(&env.router, Method::POST, "/api/sync/seed", Some("push-token-123"), br#"{"folder_ids":[]}"#.to_vec()).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(std::fs::read(&seed).unwrap(), orig);

    // GET not allowed.
    let (st, _) = req_with(&env.router, Method::GET, "/api/sync/seed", Some("push-token-123"), vec![]).await;
    assert_eq!(st, StatusCode::METHOD_NOT_ALLOWED);

    // Valid push -> 200, file replaced atomically, new videos added, state preserved.
    let (st, rep) = req_with(&env.router, Method::POST, "/api/sync/seed", Some("push-token-123"), live.clone()).await;
    assert_eq!(st, StatusCode::OK, "{rep}");
    assert_eq!(rep["ok"], true);
    assert!(rep["added"].as_u64().unwrap() > 0, "{rep}");
    assert_eq!(std::fs::read(&seed).unwrap(), live);
    assert!(env.store.count() > before);
    let leftovers: Vec<_> = std::fs::read_dir(dir.path()).unwrap().filter_map(|e| e.ok()).filter(|e| e.file_name().to_string_lossy().contains(".tmp-")).collect();
    assert!(leftovers.is_empty(), "temp files left behind");

    let (_, d_after) = req_with(&env.router, Method::GET, &format!("/api/videos/{vid}"), None, vec![]).await;
    assert_eq!(d_after["current_time_sec"], d_before["current_time_sec"]);
    assert_eq!(d_after["status"], d_before["status"]);
    assert_eq!(d_after["current_time_sec"], 7.5);

    // Health exposes last_synced_at for frontend polling.
    let (st, h) = req_with(&env.router, Method::GET, "/api/health", None, vec![]).await;
    assert_eq!(st, StatusCode::OK);
    assert!(h["last_synced_at"].is_string(), "{h}");
    assert_eq!(h["sync_mode"], "local");

    // Simulated restart: a fresh provider reading the persistent seed sees the pushed content.
    let p = FixtureProvider { path: env.seed_path.clone() };
    let snap = p.fetch(&std::collections::HashMap::new(), true).await.unwrap();
    assert!(snap.ids.len() > 17);
}

#[tokio::test]
async fn seed_push_disabled_without_token() {
    let dir = TempDir::new().unwrap();
    let seed = copy_fixture(&dir, "seed.json");
    let env = setup_hook(
        crate::server::SyncConfig { seed_path: Some(seed.clone()), ..Default::default() },
        seed,
    );
    let (st, _) = req_with(&env.router, Method::POST, "/api/sync/seed", Some("anything"), b"{}".to_vec()).await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
}

#[derive(Clone, Default)]
struct HookLog {
    calls: Arc<AtomicUsize>,
    last: Arc<std::sync::Mutex<Option<(String, Vec<u8>)>>>,
    status: Arc<AtomicUsize>,
}

async fn start_hook(log: HookLog) -> String {
    use axum::extract::State;
    let app = Router::new().route(
        "/hook",
        post(move |State(l): State<HookLog>, headers: axum::http::HeaderMap, body: axum::body::Bytes| async move {
            l.calls.fetch_add(1, Ordering::SeqCst);
            let sig = headers.get("x-reel-signature").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
            *l.last.lock().unwrap() = Some((sig, body.to_vec()));
            let code = l.status.load(Ordering::SeqCst);
            StatusCode::from_u16(if code == 0 { 200 } else { code as u16 }).unwrap()
        }),
    ).with_state(log);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { let _ = axum::serve(listener, app).await; });
    format!("http://{addr}/hook")
}

#[tokio::test]
async fn webhook_mode_signs_cooldown_and_local_override() {
    let log = HookLog::default();
    let url = start_hook(log.clone()).await;
    let dir = TempDir::new().unwrap();
    let seed = copy_fixture(&dir, "seed.json");
    let env = setup_hook(
        crate::server::SyncConfig {
            webhook_url: Some(url),
            webhook_secret: Some("hook-secret".into()),
            seed_path: Some(seed.clone()),
            ..Default::default()
        },
        seed,
    );

    // Page load style reads never fire the webhook.
    req_with(&env.router, Method::GET, "/api/health", None, vec![]).await;
    req_with(&env.router, Method::GET, "/api/videos", None, vec![]).await;
    assert_eq!(log.calls.load(Ordering::SeqCst), 0);

    let (st, r) = req_with(&env.router, Method::POST, "/api/sync", None, br#"{"full":false}"#.to_vec()).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(r["mode"], "webhook");
    assert_eq!(r["triggered"], true);
    assert_eq!(r["cooldown_sec"], 20);
    assert_eq!(log.calls.load(Ordering::SeqCst), 1);
    // Webhook mode must not run the local sync itself.
    assert_eq!(env.store.count(), 0);

    let (sig, body) = log.last.lock().unwrap().clone().unwrap();
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["source"], "reel");
    assert_eq!(v["folder_id"], "1000000000000000002");
    let t = v["triggered_at"].as_i64().unwrap();
    assert_eq!(sig, crate::server::webhook_signature("hook-secret", t, &body));
    assert!(sig.starts_with(&format!("t={t},v1=")));

    // Double tap -> cooldown, no second webhook.
    let (st, r) = req_with(&env.router, Method::POST, "/api/sync", None, vec![]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(r["triggered"], false);
    assert_eq!(r["cooldown"], true);
    assert!(r["retry_after_sec"].as_u64().unwrap() >= 1 && r["retry_after_sec"].as_u64().unwrap() <= 20);
    assert_eq!(log.calls.load(Ordering::SeqCst), 1);

    // ?local=1 runs the local sync even during cooldown.
    let (st, r) = req_with(&env.router, Method::POST, "/api/sync?local=1", None, vec![]).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(r["ok"], true);
    assert!(r.get("mode").is_none());
    assert!(env.store.count() > 0);
    assert_eq!(log.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn webhook_failure_returns_502_and_allows_retry() {
    let log = HookLog::default();
    log.status.store(500, Ordering::SeqCst);
    let url = start_hook(log.clone()).await;
    let dir = TempDir::new().unwrap();
    let seed = copy_fixture(&dir, "seed.json");
    let env = setup_hook(
        crate::server::SyncConfig {
            webhook_url: Some(url),
            webhook_secret: Some("hook-secret".into()),
            seed_path: Some(seed.clone()),
            ..Default::default()
        },
        seed,
    );
    let (st, _) = req_with(&env.router, Method::POST, "/api/sync", None, vec![]).await;
    assert_eq!(st, StatusCode::BAD_GATEWAY);
    log.status.store(200, Ordering::SeqCst);
    let (st, r) = req_with(&env.router, Method::POST, "/api/sync", None, vec![]).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(r["triggered"], true);
    assert_eq!(log.calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn host_cors_seed_token_and_dotfile_hardening() {
    let env = setup(true, None, false, vec![]);
    let (st, _) = req_json(
        &env.router,
        Request::builder()
            .uri("/api/videos")
            .header("Host", "evil.attacker.com:8790")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, _) = req_json(
        &env.router,
        Request::builder()
            .uri("/api/videos")
            .header("Host", "192.0.2.10:8790")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let resp = env
        .router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/health")
                .header("Origin", "https://evil.example")
                .header("Host", "localhost:8790")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(resp.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN).is_none());
    assert_eq!(
        resp.headers().get(header::REFERRER_POLICY).unwrap(),
        "no-referrer"
    );
    assert_eq!(
        resp.headers().get(header::X_CONTENT_TYPE_OPTIONS).unwrap(),
        "nosniff"
    );

    let env_static = setup(true, None, false, vec![]);
    std::fs::write(env_static._tmp.path().join("static/.secret"), "nope").unwrap();
    let hidden = env_static
        .router
        .clone()
        .oneshot(Request::builder().uri("/.secret").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(hidden.status(), StatusCode::NOT_FOUND);

    let dir = TempDir::new().unwrap();
    let seed = copy_fixture(&dir, "seed.json");
    let store = Arc::new(Store::open(&dir.path().join("reel.db").to_string_lossy()).unwrap());
    let provider: Arc<dyn Provider> = Arc::new(FixtureProvider { path: seed.clone() });
    let syncer = Arc::new(Syncer::new(Arc::clone(&store), provider));
    let queue = ArchiveQueue::disabled(Arc::clone(&store));
    let state = AppState::new_with_sync(
        store,
        syncer,
        queue,
        None,
        Some("api-token-aaa".into()),
        vec![],
        vec![],
        crate::server::SyncConfig {
            push_token: Some("push-token-bbb".into()),
            seed_path: Some(seed.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    let router = build_router(state);
    let body = std::fs::read(&seed).unwrap();
    let (st, _) = req_with(&router, Method::POST, "/api/sync/seed", Some("push-token-bbb"), body).await;
    assert_eq!(st, StatusCode::OK);
}

#[test]
fn archive_url_allowlists() {
    assert!(crate::archive::is_x_status_url("https://x.com/user/status/123"));
    assert!(!crate::archive::is_x_status_url("https://evil.example/status/123"));
    assert!(!crate::archive::is_x_status_url("http://x.com/user/status/123"));
}

#[tokio::test]
async fn stale_progress_does_not_overwrite_newer_and_media_blocks_loopback() {
    let env = setup(false, None, false, vec![]);
    env.syncer.run(false).await.unwrap();
    let id = env.store.list(&crate::models::ListQuery {
        status: "all".into(),
        plex_status: "all".into(),
        sort: "published_at".into(),
        order: "desc".into(),
        limit: 1,
        offset: 0,
        q: String::new(),
    }).0[0].id.clone();

    let (st, newer) = req_json(
        &env.router,
        Request::builder()
            .method(Method::PATCH)
            .uri(format!("/api/videos/{id}/progress"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                r#"{"current_time_sec":40,"duration_sec":100,"updated_at":"2099-01-01T00:00:00Z"}"#,
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{newer}");
    let (st, stale) = req_json(
        &env.router,
        Request::builder()
            .method(Method::PATCH)
            .uri(format!("/api/videos/{id}/progress"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                r#"{"current_time_sec":5,"duration_sec":100,"updated_at":"2000-01-01T00:00:00Z"}"#,
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{stale}");
    assert!((stale["current_time_sec"].as_f64().unwrap() - 40.0).abs() < 0.01);

    let media = env
        .router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/media?url=http://127.0.0.1/thumb.jpg")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(media.status(), StatusCode::BAD_GATEWAY);
}
