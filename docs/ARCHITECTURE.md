# Architecture

Folio and Reel are sibling apps with the same shape: a Rust HTTP server, a SQLite database, and a static progressive web app served from the same origin.

```
 Browser / iPad / phone
        │  HTTPS or LAN
        ▼
 ┌──────────────────────────────┐
 │ Rust binary                  │
 │  axum router                 │
 │   /api/*   JSON API          │
 │   /*       static PWA        │
 │  sync provider               │
 │   fixture  seed JSON         │
 │   xapi     X API OAuth 2.0   │
 │  rusqlite (bundled SQLite)   │
 └──────────────┬───────────────┘
                │
                ▼
          /data volume
          SQLite + pushed seed
```

## Backend

- **HTTP:** `axum` on `hyper`, HTTP/1.1, with header read timeouts, a connection cap, and bounded graceful shutdown. The binary binds to `127.0.0.1` by default. Docker Compose sets `BIND=0.0.0.0` so published ports work.
- **Storage:** `rusqlite` with bundled SQLite in WAL mode. One file per app under `/data`.
- **Outbound TLS:** `rustls`, used for the X API and webhooks.
- **Providers:**
  - `fixture` reads a seed JSON file. A seed pushed through `POST /api/sync/seed` is stored under `/data` and takes precedence.
  - `xapi` calls `GET /2/users/{id}/bookmarks/folders/{folder_id}` and refreshes OAuth 2.0 tokens when needed. Rotated tokens are stored in SQLite.
- **Sync rules:** new posts are added, changed content is refreshed, and posts missing from the folder snapshot are marked as removed. User state is never reset by a sync.

### Folio specifics

- Splits article text into paragraphs, headings, quotes, and list items.
- Computes word count and reading time (238 words per minute).
- Generates a short extractive summary for items at or above `SUMMARY_MIN_WORDS` (default 600).
- Stores scroll progress, scroll position, and paragraph index so reading resumes where it stopped.
- Pin, snooze, and dismiss live in SQLite and survive syncs.
- Linked-article import and the image cache fetch only ordinary http(s) URLs and refuse private or local addresses.

### Reel specifics

- Normalizes X API media into one playable video per post, choosing the highest-bitrate MP4 and keeping the HLS playlist as an alternate.
- Uses a quoted post's video when the bookmarked post has none.
- Stores playback position and watched state.
- Optional Plex archiving (`PLEX_ARCHIVER`) can save the best MP4 into a library folder. It is off in the published compose files.
- Thumbnails can be cached on the server and served from the same origin.

## Frontend

Both frontends are static PWAs: HTML, CSS, and JavaScript, with a service worker for the app shell and a web manifest for installation.

- **Folio Focus mode** hides the queue and chrome for reading on iPad.
- **Reel cinema player** uses a dark stage and a HUD that hides during playback. On iPad and iPhone Safari it enters native fullscreen with `webkitEnterFullscreen`.
- **Thumb rails** place Sync and navigation on the right edge for one-handed use, with layouts for phones and foldables.
- **Referrer policy.** `video.twimg.com` rejects requests that include a Referer from another site with HTTP 403. Reel sends no referrer, via `<meta name="referrer" content="no-referrer">` and `referrerpolicy="no-referrer"` on the video element.
- **Self-hosted fonts.** Type files live under `frontend/fonts/`. The CSP allows scripts and fonts from this origin only.
- **Folio book mode.** On an unfolded Duo-sized screen the reader uses two columns with the hinge as the spine.

## Sync paths

| Mode | Trigger | Data path |
| --- | --- | --- |
| JSON seed import | Startup or manual file | Seed file → provider → SQLite |
| Direct X API | Sync tap or startup | X API → provider → SQLite |
| Webhook + push | Sync tap | App → signed webhook → automation → `POST /api/sync/seed` → seed file in `/data` → SQLite |

Details and configuration: [SYNC_MODES.md](SYNC_MODES.md). HTTP details: [Folio API](../folio/API_CONTRACT.md), [Reel API](../reel/API_CONTRACT.md).

## Containers

Each Dockerfile is a multi-stage build: compile with Rust, then copy the binary, frontend, and sample seed into an Ubuntu runtime image. The process runs as an unprivileged user. `/app` is root-owned and read-only at runtime; `/data` is the writable state. Compose also drops capabilities, enables `no-new-privileges`, and mounts a `/tmp` tmpfs.
