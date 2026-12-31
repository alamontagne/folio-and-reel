# AGENTS.md: Folio & Reel playbook

This file is for AI agents deploying, running, or integrating Folio and Reel. Follow it top to bottom. Human overview: [README.md](README.md).

## 1. What this repo is

| App | Folder it serves | Port | Binary name |
| --- | --- | --- | --- |
| **Folio** | X bookmarks folder "To read" (long-form reader) | `8789` | `x-to-read-pass3` |
| **Reel** | X bookmarks folder "To watch" (video player) | `8790` | `x-to-watch-pass2` |

Each app is one Rust binary (`axum` + `rusqlite` + `rustls`) that serves a static PWA and a JSON API under `/api`, with state in one SQLite file.

## 2. Directory map

```
docker-compose.yml              Both apps (start here)
AGENTS.md                       This file
README.md
LICENSE
docs/ARCHITECTURE.md
docs/SYNC_MODES.md
docs/screenshots/
examples/push-seed.sh           Push a seed to Folio or Reel
examples/Caddyfile.mtls.snippet Optional mTLS reverse proxy for seed pushes
folio/
  backend/                      Cargo project (src/, fixtures/ used by tests)
  frontend/                     PWA (index.html, probe.js, app.js, api.js, app.css, sw.js, fonts/, assets/)
  sample-seed.json              Synthetic Folio seed, bundled into the image
  Dockerfile                    Multi-stage build, context = folio/
  docker-compose.yml            Folio only
  .env.example                 Optional settings template (no secrets)
  API_CONTRACT.md               Full HTTP API
reel/
  backend/
  frontend/                     PWA + fonts/ + media/ sample clips and posters
  sample-seed.json              Synthetic Reel seed, bundled into the image
  Dockerfile                    Multi-stage build, context = reel/
  docker-compose.yml
  .env.example
  API_CONTRACT.md
```

## 3. Deploy

Requires Docker with the Compose plugin.

```bash
docker compose up -d --build
```

Readiness (repeat until HTTP 200):

```bash
curl -fsS http://localhost:8789/api/health   # Folio, expect "status":"ok"
curl -fsS http://localhost:8790/api/health   # Reel,  expect "status":"ok"
```

Single app:

```bash
cd folio && docker compose up -d --build
cd reel  && docker compose up -d --build
```

Stop, keeping data: `docker compose down`. Delete data too: `docker compose down -v`.

Without Docker (Rust 1.89+):

```bash
cd folio/backend && cargo build --release
PORT=8789 BIND=127.0.0.1 STATIC_DIR=../frontend FIXTURE_PATH=../sample-seed.json DB_PATH=./data/folio.sqlite ./target/release/x-to-read-pass3

cd reel/backend && cargo build --release
PORT=8790 BIND=127.0.0.1 STATIC_DIR=../frontend FIXTURE_PATH=../sample-seed.json DB_PATH=./data/reel.sqlite ./target/release/x-to-watch-pass2
```

The binaries bind to `127.0.0.1` by default. A non-loopback bind requires `API_TOKEN` unless `ALLOW_INSECURE_LAN=1`.

Tests:

```bash
cd folio/backend && cargo test
cd reel/backend && cargo test
```

## 4. Environment variables

No variable is required for the default demo. Defaults below are the image defaults from each Dockerfile unless noted.

### Folio

| Variable | Required | Default | Purpose |
| --- | --- | --- | --- |
| `PORT` | no | `8789` | Listen port |
| `BIND` | no | `127.0.0.1` (binary); Compose sets `0.0.0.0` | Listen address |
| `DB_PATH` | no | `/data/folio.sqlite` | SQLite file |
| `STATIC_DIR` / `FRONTEND_DIR` | no | `/app/frontend` | PWA directory |
| `SYNC_PROVIDER` | no | `fixture` | `fixture` (seed files) or `xapi` (direct X API) |
| `FIXTURE_PATH` | no | `/app/fixtures/sample-seed.json` | Bundled seed used until a seed is pushed |
| `LIVE_SEED_PATH` | no | `/data/to-read-live-seed.json` | Where `POST /api/sync/seed` stores the pushed seed; preferred over `FIXTURE_PATH` once present |
| `SEED_ON_START` | no | `1` | Seed an empty database at startup |
| `SUMMARY_MIN_WORDS` | no | `600` | Word count at which an item gets a summary popup |
| `API_TOKEN` | no | unset | Required when `BIND` is not loopback, unless `ALLOW_INSECURE_LAN=1`. If set, every `/api/*` call except `GET /api/health` and `POST /api/sync/seed` needs `Authorization: Bearer <API_TOKEN>` |
| `ALLOW_INSECURE_LAN` | no | unset | Set to `1` only for a trusted LAN bind without a token |
| `ALLOWED_HOSTS` | no | unset | Extra Host header values allowed (localhost and IP literals always allowed) |
| `TRUSTED_ORIGINS` | no | unset | Extra origins allowed for CORS |
| `SYNC_WEBHOOK_URL` | mode 3 | unset | Where to send the signed sync webhook. Empty = local sync. Must be HTTPS except loopback or `ALLOW_INSECURE_WEBHOOK=1` |
| `ALLOW_INSECURE_WEBHOOK` | no | unset | Allow a non-HTTPS webhook URL |
| `SYNC_WEBHOOK_SECRET` | mode 3 | unset | HMAC secret for `X-Folio-Signature` |
| `SYNC_PUSH_TOKEN` | mode 3 | unset | Bearer token accepted by `POST /api/sync/seed`. Empty = endpoint returns 503 |
| `X_USER_ID` | mode 2 | empty | Your numeric X user id |
| `X_FOLDER_ID` | mode 2 | empty | Your "To read" bookmark folder id |
| `X_ACCESS_TOKEN` | mode 2 | unset | OAuth 2.0 user access token |
| `X_REFRESH_TOKEN` | mode 2 | unset | OAuth 2.0 refresh token (needs `offline.access`) |
| `X_CLIENT_ID` | mode 2 | unset | OAuth 2.0 client id |
| `X_CLIENT_SECRET` | mode 2 | unset | OAuth 2.0 client secret (confidential clients) |
| `X_API_BASE` | no | `https://api.x.com` | API base URL |
| `MEDIA_CACHE_DIR` | no | `/data/media-cache` | Cached article images |

### Reel

| Variable | Required | Default | Purpose |
| --- | --- | --- | --- |
| `PORT` | no | `8790` | Listen port |
| `BIND` | no | `127.0.0.1` (binary); Compose sets `0.0.0.0` | Listen address |
| `DB_PATH` | no | `/data/reel.sqlite` | SQLite file |
| `STATIC_DIR` / `FRONTEND_DIR` | no | `/app/frontend` | PWA directory |
| `SYNC_PROVIDER` | no | `fixture` | `fixture` or `xapi` |
| `FIXTURE_PATH` | no | `/app/fixtures/sample-seed.json` | Bundled seed copied to `SEED_PATH` on first start |
| `SEED_PATH` | no | `/data/to-watch.live.json` | Persistent seed read by the fixture provider and replaced by `POST /api/sync/seed` |
| `SEED_ON_START` | no | `1` | Seed an empty database at startup |
| `API_TOKEN` | no | unset | Required when `BIND` is not loopback, unless `ALLOW_INSECURE_LAN=1`. If set, every `/api/*` call except `GET /api/health` and `POST /api/sync/seed` needs `Authorization: Bearer <API_TOKEN>` |
| `ALLOW_INSECURE_LAN` | no | unset | Set to `1` only for a trusted LAN bind without a token |
| `ALLOWED_HOSTS` | no | unset | Extra Host header values allowed (localhost and IP literals always allowed) |
| `TRUSTED_ORIGINS` | no | unset | Extra origins allowed for CORS |
| `SYNC_WEBHOOK_URL` | mode 3 | unset | Signed sync webhook target. Empty = local sync. Must be HTTPS except loopback or `ALLOW_INSECURE_WEBHOOK=1` |
| `ALLOW_INSECURE_WEBHOOK` | no | unset | Allow a non-HTTPS webhook URL |
| `SYNC_WEBHOOK_SECRET` | mode 3 | unset | HMAC secret for `X-Reel-Signature` |
| `SYNC_PUSH_TOKEN` | mode 3 | unset | Bearer token accepted by `POST /api/sync/seed` |
| `X_USER_ID` | mode 2 | empty | Your numeric X user id |
| `X_FOLDER_ID` | mode 2 | empty | Your "To watch" bookmark folder id |
| `X_FOLDER_NAME` | no | `To watch` | Display name |
| `X_ACCESS_TOKEN`, `X_REFRESH_TOKEN`, `X_CLIENT_ID`, `X_CLIENT_SECRET` | mode 2 | unset | OAuth 2.0 credentials |
| `X_API_BASE` | no | `https://api.x.com` | API base URL |
| `PLEX_ARCHIVER` | no | `off` | `off`, `mock`, `direct`, or `ytdlp` |
| `PLEX_X_VIDEOS_DIR` / `PLEX_ARCHIVE_DIR` | no | `./data/plex-x-videos` | Archive destination |
| `YTDLP_PATH` / `YTDLP_BIN` | no | `yt-dlp` | yt-dlp binary |
| `YTDLP_COOKIES_FILE` | no | unset | Optional cookies file for yt-dlp |
| `ARCHIVE_MAX_BYTES` | no | `8589934592` | Maximum archived download size |
| `MEDIA_CACHE_DIR` | no | `/data/media-cache` | Cached thumbnails |

Never commit real tokens. Keep them in an untracked local file or a secret manager.

## 5. Seed schemas

A seed is a full snapshot of the folder. Items missing from a new snapshot are marked as removed from the folder; their reading or watch state is kept.

### Folio seed (`to-read-live-seed.json`)

Top level:

| Field | Type | Required | Notes |
| --- | --- | --- | --- |
| `folder_id` | string | no | Folder id, informational |
| `folder_name` | string | no | e.g. `"To read"` |
| `items` | array | yes | Articles. Must be present for a useful seed |
| `unavailable` | array | no | `{"id": "...", "reason": "not_authorized"}` |

Each `items[]` object:

| Field | Type | Required | Notes |
| --- | --- | --- | --- |
| `id` | string | yes | X post id |
| `content_type` | string | yes | `x_article`, `long_post`, `post`, `external_link`, or `thread` |
| `title` | string or null | no | Article title; null for plain posts |
| `author_name` | string | no | |
| `author_handle` | string | no | Without `@` |
| `published_at` | string | yes | RFC 3339 UTC, e.g. `2026-12-21T13:10:00Z` |
| `source_url` | string | no | `https://x.com/<handle>/status/<id>` |
| `external_url` | string or null | no | For `external_link` |
| `lang` | string | no | e.g. `en` |
| `body_text` | string | yes for readable items | Full text. Paragraphs separated by blank lines. Short lines without ending punctuation become headings |
| `links` | array | no | `{"url": "...", "label": "..."}` |
| `quoted_post` | object or null | no | `{"id": "...", "author_handle": "...", "text": "..."}` |
| `media` | array | no | `{"media_key": "...", "type": "photo", "url": null}` |

Minimal valid Folio seed:

```json
{
  "folder_id": "1000000000000000001",
  "folder_name": "To read",
  "items": [
    {
      "id": "1900000000000000101",
      "content_type": "x_article",
      "title": "Example article title",
      "author_name": "Example Author",
      "author_handle": "example_author",
      "published_at": "2026-12-21T13:10:00Z",
      "source_url": "https://x.com/example_author/status/1900000000000000101",
      "external_url": null,
      "lang": "en",
      "body_text": "First paragraph of the article.\n\nSecond paragraph.",
      "links": [],
      "quoted_post": null,
      "media": []
    }
  ],
  "unavailable": []
}
```

See [folio/sample-seed.json](folio/sample-seed.json).

### Reel seed (`to-watch.live.json`)

Reel reads the X API v2 response shape, so a folder fetch with expansions can be passed through almost unchanged.

Top level:

| Field | Type | Required | Notes |
| --- | --- | --- | --- |
| `folder_id` | string | no | |
| `folder_name` | string | no | |
| `folder_ids` | string[] | yes | Post ids in folder order (newest bookmark first). Must be non-empty or the push is rejected with 400 |
| `unavailable` | array | no | `{"id": "...", "reason": "not_found"}` |
| `posts` | object | yes | `{"data": [...], "includes": {...}, "errors": [...]}` |

`posts.data[]` (one per bookmarked post):

| Field | Type | Notes |
| --- | --- | --- |
| `id` | string | Post id, listed in `folder_ids` |
| `author_id` | string | Matches `posts.includes.users[].id` |
| `created_at` | string | e.g. `2026-12-24T22:10:00.000Z` |
| `text` | string | Post text; trailing `https://t.co/...` links are stripped from titles |
| `note_tweet` | object | Optional `{"text": "..."}` for long posts |
| `attachments.media_keys` | string[] | Media keys on the post |
| `referenced_tweets` | array | Optional `[{"type": "quoted", "id": "..."}]`; if the post has no video, the quoted post's video is used |

`posts.includes`:

| Field | Notes |
| --- | --- |
| `users[]` | `{"id", "name", "username"}` |
| `media[]` | `{"media_key", "type": "video", "duration_ms", "width", "height", "preview_image_url", "variants": [{"bit_rate", "content_type": "video/mp4", "url"}]}`. The highest-bitrate MP4 is played. Posts without a video are skipped |
| `tweets[]` | Quoted posts, same shape as `data[]` |

Minimal valid Reel seed:

```json
{
  "folder_id": "1000000000000000002",
  "folder_name": "To watch",
  "folder_ids": ["1900200000000000001"],
  "unavailable": [],
  "posts": {
    "data": [
      {
        "id": "1900200000000000001",
        "author_id": "9000000101",
        "created_at": "2026-12-24T22:10:00.000Z",
        "text": "Example video title https://t.co/sample0001",
        "lang": "en",
        "attachments": { "media_keys": ["13_1800200000000000001"] }
      }
    ],
    "includes": {
      "users": [{ "id": "9000000101", "name": "Example Author", "username": "example_author" }],
      "media": [
        {
          "media_key": "13_1800200000000000001",
          "type": "video",
          "duration_ms": 32000,
          "width": 1280,
          "height": 720,
          "preview_image_url": "https://pbs.twimg.com/amplify_video_thumb/1800200000000000001/img/example.jpg",
          "variants": [
            { "bit_rate": 2176000, "content_type": "video/mp4", "url": "https://video.twimg.com/amplify_video/1800200000000000001/vid/avc1/1280x720/example.mp4" }
          ]
        }
      ],
      "tweets": []
    }
  }
}
```

See [reel/sample-seed.json](reel/sample-seed.json). Its media URLs are relative paths to the bundled demo clips, which is fine for local demos.

### Pushing a seed

```bash
curl -fsS -X POST http://localhost:8789/api/sync/seed \
  -H "Authorization: Bearer $SYNC_PUSH_TOKEN" \
  -H "Content-Type: application/json" \
  --data-binary @to-read-live-seed.json

curl -fsS -X POST http://localhost:8790/api/sync/seed \
  -H "Authorization: Bearer $SYNC_PUSH_TOKEN" \
  -H "Content-Type: application/json" \
  --data-binary @to-watch.live.json
```

Or: `PUSH_TOKEN=... examples/push-seed.sh folio to-read-live-seed.json`.

Responses: `200` with a sync summary (`added`, `updated`, `unchanged`, `removed_from_folder`, ...); `400` invalid seed; `401` wrong or missing token; `503` `SYNC_PUSH_TOKEN` not configured. Maximum body 16 MiB. The file is written atomically, then a sync runs.

Mode 1 without pushing: replace the sample seed and rebuild, or mount your file over `FIXTURE_PATH`.

## 6. Webhook signature (mode 3)

When `SYNC_WEBHOOK_URL` is set and the user taps Sync, the app sends:

```http
POST <SYNC_WEBHOOK_URL>
Content-Type: application/json
X-Folio-Signature: t=<unix seconds>,v1=<hex>      (Reel sends X-Reel-Signature)

{"source":"folio","folder_id":"1000000000000000001","triggered_at":1798460000}
```

- Signed payload: the ASCII timestamp, a literal dot, then the exact raw request body: `<t>.<body>`.
- `v1` = lowercase hex HMAC-SHA256 of that payload, keyed with `SYNC_WEBHOOK_SECRET`.
- Reject timestamps older than a few minutes, and compare signatures in constant time.
- Repeated taps within 20 seconds return `{"mode":"webhook","triggered":false,"cooldown":true}` and do not send another webhook.

Verify (Python):

```python
import hmac, hashlib, time

def verify(secret: str, header: str, body: bytes, tolerance: int = 300) -> bool:
    parts = dict(p.split("=", 1) for p in header.split(","))
    t = int(parts["t"])
    if abs(time.time() - t) > tolerance:
        return False
    expected = hmac.new(secret.encode(), f"{t}.".encode() + body, hashlib.sha256).hexdigest()
    return hmac.compare_digest(expected, parts.get("v1", ""))
```

Sign a test delivery (shell):

```bash
SECRET="replace-me"
BODY='{"source":"folio","folder_id":"1000000000000000001","triggered_at":'$(date +%s)'}'
T=$(date +%s)
V1=$(printf '%s.%s' "$T" "$BODY" | openssl dgst -sha256 -hmac "$SECRET" | awk '{print $NF}')
curl -fsS -X POST https://your-automation.example.com/webhook \
  -H "Content-Type: application/json" \
  -H "X-Folio-Signature: t=$T,v1=$V1" \
  --data "$BODY"
```

After receiving the webhook, the automation fetches the folder and pushes the seed (section 5).

## 7. Gotchas

1. **Persist `/data`.** The SQLite database and pushed seeds live in `/data`. The root compose file uses named volumes `folio-data` and `reel-data`; the per-app files bind-mount `./data`. Without a volume, progress is lost when the container is recreated.
2. **`no-referrer` for `video.twimg.com`.** X's video CDN returns HTTP 403 when a request carries a Referer from another origin. Reel sets `<meta name="referrer" content="no-referrer">` and `referrerpolicy="no-referrer"` on `<video>`. If you add a proxy or change the HTML, keep both. A proxy must not add a Referer.
3. **`?local=1` on page load.** In webhook mode, `POST /api/sync` fires the webhook. Folio's quiet refresh when the app opens calls `POST /api/sync?local=1`, which syncs from the local seed and never fires the webhook. Reel does not sync on open; only a tap on Sync calls `POST /api/sync`. Agents or scripts that refresh data should use `?local=1` unless they intend to trigger the automation.
4. **Seed push auth.** `POST /api/sync/seed` uses `SYNC_PUSH_TOKEN`, not `API_TOKEN`. Keep the two tokens distinct.
5. **Empty seeds.** Folio rejects a seed with a missing or empty `items` array. Reel rejects a seed with no `folder_ids`, because it would mark every video as removed.
6. **Startup seeding only fills an empty database.** Changing the bundled sample after first start does not replace existing rows; push a seed or clear the volume.
7. **Loopback by default.** A non-loopback bind refuses to start without `API_TOKEN` unless `ALLOW_INSECURE_LAN=1`. Set `API_TOKEN` or use an authenticating proxy before exposing either port.
8. **HTTPS webhooks.** `SYNC_WEBHOOK_URL` must be HTTPS. Redirects are not followed.
9. **Ordinary URLs only.** Bookmark links, image cache, and Folio article import accept only `http`/`https` URLs. Private, loopback, and LAN addresses are refused.
10. **Self-hosted fonts.** Do not reintroduce Google Fonts; the CSP allows fonts from this origin only.

## 8. Checklist before finishing

- [ ] `docker compose up -d` succeeds
- [ ] `/api/health` returns `ok` on 8789 and 8790
- [ ] Sample items appear in both apps
- [ ] `/data` is on a volume
- [ ] No secrets committed
- [ ] User asked before exposing ports beyond localhost
