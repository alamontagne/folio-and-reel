<div align="center">

# Folio & Reel

**Two small, self-hosted apps for the X bookmarks you actually meant to get to.**

Folio is a distraction-free reader for your **To read** folder.
Reel is a cinema-style player for your **To watch** folder.

[Quick start](#quick-start) · [Set up with your AI agent](#set-up-with-your-ai-agent) · [Sync modes](#three-ways-to-sync) · [Engineering notes](#engineering-notes) · [Agent playbook](AGENTS.md)

</div>

<p align="center">
  <img src="docs/screenshots/folio-focus.png" alt="Folio Focus mode on iPad, showing a long-form article" width="48%">
  <img src="docs/screenshots/reel-cinema.png" alt="Reel cinema player with the sample clips" width="48%">
</p>

---

## Why these exist

X bookmarks are easy to save and hard to come back to. Long articles sit in a feed built for scrolling, and saved videos open inside the same timeline that pulled you away in the first place.

Folio and Reel split that pile into two calm queues, one for reading and one for watching. Each app is a single Rust binary with a SQLite file, served as an installable web app that feels at home on an iPad, a foldable, or a phone. There is no feed, no recommendations, and no account to create.

|  | **Folio** · To read | **Reel** · To watch |
| --- | --- | --- |
| **Purpose** | Long-form reading: X Articles, long posts, linked essays | Saved videos, played one after another |
| **Main view** | Serif reader with saved scroll position and paragraph | Dark cinema player with resume-from-timestamp |
| **Focus** | iPad Focus mode hides the queue and chrome | Native Safari fullscreen via `webkitEnterFullscreen` |
| **Progress** | Unread, reading, done; finish by reaching the end or marking done | Position, watched, reopen; end card offers the next video |
| **Tools** | Search, pin/snooze/dismiss, linked-article import, Duo book mode | Search and length filters, playback speed, offline downloads |
| **Summaries** | Short extractive summary for long pieces | Titles derived from the post text |
| **Port** | `:8789` | `:8790` |
| **Storage** | SQLite in a `/data` volume | SQLite in a `/data` volume |

## Quick start

You need Docker with Compose. No X API keys are required for this.

```bash
git clone https://github.com/alamontagne/folio-and-reel.git
cd folio-and-reel
docker compose up -d
```

Then open:

- Folio: http://localhost:8789
- Reel: http://localhost:8790

Both start with the included synthetic sample seeds, so there is something to read and play right away. The Reel samples play the bundled demo clips in `reel/frontend/media/`.

Check that both are ready:

```bash
curl -s http://localhost:8789/api/health
curl -s http://localhost:8790/api/health
```

To run one app on its own, use `folio/docker-compose.yml` or `reel/docker-compose.yml`.

## Set up with your AI agent

Most people will hand this repo to a coding agent. Point it at the playbook:

> Clone https://github.com/alamontagne/folio-and-reel and read AGENTS.md first. Deploy Folio and Reel with `docker compose up -d`, confirm `/api/health` on ports 8789 and 8790, then help me choose a sync mode from docs/SYNC_MODES.md. Do not commit secrets, and ask me before exposing either app beyond localhost.

[**AGENTS.md**](AGENTS.md) lists the directory map, commands, environment variables, seed JSON schemas, webhook signature format, and the gotchas that are easy to miss.

## Three ways to sync

| Mode | Needs | Best for |
| --- | --- | --- |
| **1. JSON seed import** | A seed file in the documented shape | Trying the apps, or importing from any bookmark export or script. Zero API keys. |
| **2. Direct X API OAuth 2.0** | An X developer app and user tokens | Letting the server pull your folder itself when you tap Sync. |
| **3. On-demand webhook + push** | An automation that can read your bookmarks | Syncing without paying for X API calls, using your own agent or scripts. |

**1. JSON seed import.** Put a seed file where the app reads it, or replace `folio/sample-seed.json` / `reel/sample-seed.json` before building. Folio reads an `items` array of articles. Reel reads the X API v2 response shape (`folder_ids` plus `posts`). The schemas are in [AGENTS.md](AGENTS.md#seed-schemas).

**2. Direct X API OAuth 2.0 sync.** Set `SYNC_PROVIDER=xapi` plus your user id, folder id, and OAuth 2.0 tokens (`bookmark.read`, `tweet.read`, `users.read`, and `offline.access` so tokens can refresh). X rotates refresh tokens; each app stores the newest pair in its SQLite database, so a restart does not fall back to a stale token.

**3. On-demand webhook + push sync.** When you tap Sync, the app sends an HMAC-signed webhook to your automation. The automation fetches the folder however it likes and pushes a seed back with an authenticated `POST /api/sync/seed`. Reading progress and watch positions are kept across pushes. See [docs/SYNC_MODES.md](docs/SYNC_MODES.md) and [examples/push-seed.sh](examples/push-seed.sh).

## Engineering notes

- **Single-binary Rust.** `axum` for HTTP, `rusqlite` with bundled SQLite, `rustls` for outbound TLS. The runtime image is small and starts quickly.
- **State survives syncs.** Reading progress, done/watched status, and playback positions live in SQLite and are never reset when new bookmarks arrive or posts leave the folder.
- **iPad Focus mode.** Folio can hide the queue and controls so only the text remains.
- **Native Safari fullscreen.** Reel uses `webkitEnterFullscreen` on iPad and iPhone, where the standard Fullscreen API is not available for video.
- **Thumb rails on phones and foldables.** Primary actions sit on a right-edge rail within thumb reach, including on foldable layouts.
- **The `video.twimg.com` 403 fix.** X's video CDN rejects requests that carry a Referer from another site. Reel sets `no-referrer` on the page and on the `<video>` element so playback works in iPad Safari.
- **Self-hosted fonts.** Both apps ship their type locally. The Content Security Policy no longer allows Google Fonts or inline scripts.
- **Folio reader tools.** Search jumps to a passage. Pin, snooze, or dismiss from the reader; hidden items stay under the Hidden filter. Images, links, quoted posts, and Open original appear in the article. On an unfolded Duo-sized screen the reader uses two columns.
- **Linked articles.** Tap Read linked article, or open `/share?url=https://example.com/essay`. Folio fetches the page through an SSRF-safe fetcher that refuses private and local addresses.
- **Reel playback.** The HUD has −10 / +10, speed, unmute, and picture-in-picture. Search and filters cover length, half-watched, and Plex state. Download saves a clip for offline playback.

More detail: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

### iPhone share sheet

Folio registers a PWA share target at `/share`. iOS Safari does not always offer PWAs in the share sheet. If Folio is missing there, use a Shortcut:

1. Create a shortcut that receives URLs from the share sheet.
2. Open `http://localhost:8789/share?url=` plus the shared URL.
3. Folio imports the page through the safe fetcher and opens the clean copy.

## Repository layout

```
.
├── AGENTS.md                  Agent playbook: commands, env vars, schemas, signatures
├── README.md
├── LICENSE                    MIT
├── docker-compose.yml         Both apps: Folio :8789, Reel :8790
├── docs/
│   ├── ARCHITECTURE.md
│   ├── SYNC_MODES.md
│   └── screenshots/
├── examples/
│   ├── push-seed.sh           Push a seed with a bearer token (optional mTLS)
│   └── Caddyfile.mtls.snippet
├── folio/
│   ├── backend/               Rust server
│   ├── frontend/              PWA
│   ├── sample-seed.json       Synthetic "To read" seed
│   ├── Dockerfile
│   ├── docker-compose.yml
│   └── API_CONTRACT.md
└── reel/
    ├── backend/
    ├── frontend/              PWA + sample clips
    ├── sample-seed.json       Synthetic "To watch" seed
    ├── Dockerfile
    ├── docker-compose.yml
    └── API_CONTRACT.md
```

## Privacy and security

The binaries bind to `127.0.0.1` by default. A non-loopback bind requires `API_TOKEN` unless `ALLOW_INSECURE_LAN=1`. The published Compose files keep `BIND=0.0.0.0` inside the container, publish the ports on loopback, and set `ALLOW_INSECURE_LAN=1` so `docker compose up` still works on localhost without a token.

Before exposing either app beyond localhost, set `API_TOKEN`, remove `ALLOW_INSECURE_LAN`, put the app behind a reverse proxy with authentication or mTLS, or do both. Keep tokens in a local untracked `.env` file or a secret store. Cross-origin browser reads are denied unless the request is same-origin or listed in `TRUSTED_ORIGINS`. `SYNC_WEBHOOK_URL` must be HTTPS.

Bookmark links and images are accepted only as ordinary `http` or `https` URLs. Image cache and linked-article fetch refuse private, loopback, link-local, and LAN addresses after DNS resolution and again after redirects. Optional `MEDIA_CACHE_DIR` defaults under the `/data` volume.

The sample seeds are invented. They contain no real bookmarks.

## License

[MIT](LICENSE) © 2026 Andy Lamontagne
