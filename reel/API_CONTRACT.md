# Reel: X "To watch" video player API contract (v1)

HTTP API served by the Reel backend (`reel/backend`, Rust + SQLite) and used by the Reel PWA (`reel/frontend`). It mirrors the Folio REST patterns in [`../folio/API_CONTRACT.md`](../folio/API_CONTRACT.md).
The frontend calls `GET /api/videos?status=all&sort=published_at&order=desc&limit=500` and reads `items`, plus the other endpoints listed below.

- Base path: `/api`
- Content type: `application/json; charset=utf-8` for every `/api` response
- Timestamps: RFC 3339 UTC strings, e.g. `2026-12-25T18:35:06Z`
- IDs: the X post ID of the **bookmarked** post, as a string. Stable across syncs.
- CORS: `Access-Control-Allow-Origin` is echoed only for the same origin or an origin listed in `TRUSTED_ORIGINS`. Cross-origin browser reads are not allowed by default. Methods `GET, POST, PATCH, OPTIONS`; headers `Content-Type, Authorization`. `OPTIONS` returns `204`.
- Auth: `API_TOKEN` is required when `BIND` is not loopback, unless `ALLOW_INSECURE_LAN=1`. When a token is set, every `/api/*` request except `GET /api/health`, `POST /api/sync/seed`, and `OPTIONS` must send `Authorization: Bearer <token>`. Seed push authenticates with `SYNC_PUSH_TOKEN` only.
- Errors: non-2xx responses are `{"error": {"code": "<snake_case>", "message": "<human text>"}}`.
  Codes: `not_found` (404), `bad_request` (400), `unauthorized` (401), `method_not_allowed` (405),
  `sync_failed` (502), `archive_unavailable` (503), `internal` (500).

## Source folder

- Folder name **"To watch"**. The folder id is yours; set it with `X_FOLDER_ID` when using the X API.
- Reel keeps posts that carry a video directly, plus posts whose quoted post carries the video. Text-only, link-only, and photo-only bookmarks are skipped.
- Videos are typically `amplify_video` media objects. `variants` holds `video/mp4` renditions with `bit_rate` plus one `application/x-mpegURL` (`.m3u8`) playlist with no `bit_rate`.
- `preview_image_url` is a `pbs.twimg.com` still. Video media objects have no `url` field; the playable URLs are in `variants`.
- The folder endpoint returns post IDs only and X does not expose bookmark time, so `bookmarked_at` is estimated exactly as in Folio.

## Enums

| Field | Values |
| --- | --- |
| `status` | `unread` (never played), `in_progress` (playback position saved, not watched), `watched` |
| `completed_reason` | `finished` (reached `progress >= 0.95`), `marked_watched` (pressed Watched / Done), or `null` |
| `plex_status` | `none`, `queued`, `downloading`, `saved`, `failed` |
| `video_source` | `post` (video attached to the bookmarked post), `quoted_post` (video attached to the post it quotes) |

## Video summary object (list rows)

Returned by `GET /api/videos`, inside detail, history, and as the response of progress/watched/reopen/archive.

```json
{
  "id": "1900200000000000001",
  "title": "Why projection rooms are painted black",
  "text": "Why projection rooms are painted black https://t.co/sample0001",
  "author_name": "Ines Calder",
  "author_handle": "inescalder",
  "published_at": "2026-12-24T22:10:00Z",
  "bookmarked_at": "2026-12-27T15:30:00Z",
  "bookmarked_at_estimated": true,
  "duration_sec": 32.0,
  "thumbnail_url": "media/poster-01.jpg",
  "video_url": "media/clip-amber.mp4",
  "hls_url": null,
  "video_width": 1280,
  "video_height": 720,
  "video_bitrate": 2176000,
  "source_url": "https://x.com/inescalder/status/1900200000000000001",
  "media_key": "13_1800200000000000001",
  "video_source": "post",
  "video_post_id": "1900200000000000001",
  "current_time_sec": 11.2,
  "max_time_sec": 11.2,
  "progress": 0.35,
  "status": "in_progress",
  "completed_reason": null,
  "completed_at": null,
  "last_played_at": "2026-12-27T15:40:00Z",
  "plex_status": "none",
  "plex_path": null,
  "plex_error": null,
  "plex_saved_at": null,
  "plex_bytes": null,
  "in_folder": true
}
```

Notes:
- `title`: the first non-empty line of the post text (note-post full text when present), with trailing `t.co` media links removed, whitespace collapsed, max 140 characters. Falls back to `"Video by @<handle>"`.
- `video_url`: the `video/mp4` variant with the highest `bit_rate`. `video_bitrate`, and `video_width`/`video_height` taken from that variant's `/<W>x<H>/` path when present, otherwise the media object's `width`/`height`.
- `hls_url`: the `application/x-mpegURL` variant, or `null`.
- `duration_sec`: `duration_ms / 1000`, 3 decimals.
- `current_time_sec`: exact saved playback position in seconds (float, >= 0).
- `progress`: float 0..1.
- `max_time_sec`: furthest playback position reached, used for watch-time stats.
- `plex_path`: absolute path of the saved file once `plex_status = "saved"`, else `null`.
- `in_folder`: false if the post was later removed from the X folder. Watch state is kept either way.

## Endpoints

### POST /api/session

When `API_TOKEN` is set, send the token as Bearer or JSON `{"token":"..."}`. On success the response sets `reel_session` as an HttpOnly cookie. Existing Bearer clients keep working. Seed push authenticates with `SYNC_PUSH_TOKEN` only.

### GET /api/media?url=

Caches an ordinary http(s) thumbnail on the server and serves it from this origin. Private and local addresses are blocked.

### GET /api/health

```json
{"status": "ok", "service": "x-to-watch", "version": "pass1-0.1.0", "impl": "go", "provider": "fixture", "archiver": "mock", "videos": 14, "time": "2026-12-27T15:30:00Z"}
```

### POST /api/sync

Pulls the "To watch" folder, keeps posts that have a video (directly or on a quoted post), extracts the
highest-bitrate MP4 URL, HLS URL, preview image, duration and dimensions. Adds new videos, refreshes
changed metadata/URLs (X media URLs can change), never resets playback position, status or Plex state.
Body optional: `{"full": false}`. `full: true` re-fetches every post in the folder.

```json
{
  "ok": true,
  "provider": "fixture",
  "folder_id": "1000000000000000002",
  "folder_name": "To watch",
  "started_at": "2026-12-27T15:30:00Z",
  "finished_at": "2026-12-27T15:30:00Z",
  "duration_ms": 3,
  "folder_items": 16,
  "video_items": 14,
  "added": 14,
  "updated": 0,
  "unchanged": 0,
  "skipped_no_video": [{"id": "…", "reason": "no_video"}],
  "removed_from_folder": 0,
  "unavailable": [],
  "total_videos": 14
}
```

With the fixture provider, repeated syncs are idempotent (`added: 0`).

### GET /api/videos

Query:
- `status`: `unread` | `in_progress` | `watched` | `all` | `open` (unread + in_progress). Default `all`.
- `plex_status`: `none` | `queued` | `downloading` | `saved` | `failed` | `all`. Default `all`.
- `sort`: `published_at` (default) | `bookmarked_at` | `title` | `duration_sec` | `progress` | `last_played_at`.
- `order`: `desc` (default) | `asc`.
- `limit`: 1..500, default 100. `offset`: default 0.
- `q`: optional case-insensitive substring over title, text and author.

```json
{
  "items": [ /* video summary objects */ ],
  "total": 14,
  "limit": 100,
  "offset": 0,
  "sort": "published_at",
  "order": "desc",
  "status": "all",
  "plex_status": "all",
  "counts": {"unread": 12, "in_progress": 1, "watched": 1, "all": 14},
  "plex_counts": {"none": 13, "queued": 0, "downloading": 0, "saved": 1, "failed": 0}
}
```

`counts` and `plex_counts` cover the whole library regardless of filters.

### GET /api/videos/{id}

Video summary fields plus:

```json
{
  "id": "…",
  "…": "all summary fields",
  "lang": "en",
  "variants": [
    {"bit_rate": 25128000, "content_type": "video/mp4", "url": "https://video.twimg.com/…/3840x2160/….mp4", "width": 3840, "height": 2160},
    {"bit_rate": null, "content_type": "application/x-mpegURL", "url": "https://video.twimg.com/…/pl/….m3u8", "width": null, "height": null}
  ],
  "quoted_post": {"id": "…", "author_handle": "…", "text": "…"},
  "prev_id": "…",
  "next_id": "…",
  "prev": {"id": "…", "title": "…"},
  "next": null
}
```

- `variants` is sorted MP4 highest bitrate first, then HLS.
- `quoted_post` is `null` unless the bookmarked post quotes another post.
- `prev_id` / `next_id` are neighbours in `published_at desc` order (`null` at the ends). `prev`/`next` add the neighbour title for the player chrome.
- Unknown id: `404 not_found`.

### PATCH /api/videos/{id}/progress

Body (all optional, at least one of `current_time_sec` or `progress` required):

```json
{"current_time_sec": 11.2, "duration_sec": 32.0, "progress": 0.35}
```

Rules:
- `current_time_sec` >= 0. `progress` within 0..1 (clamped if outside by < 0.001, else 400). `duration_sec` > 0.
- If `duration_sec` is sent and > 0 it replaces the stored duration (player-reported duration).
- If `progress` is omitted it is computed as `current_time_sec / duration_sec` (0 if duration unknown).
- If `current_time_sec` is omitted it is computed as `progress * duration_sec`.
- If `current_time_sec` exceeds the duration it is clamped to the duration.
- Saving a position > 0 on an `unread` item moves it to `in_progress`.
- If `progress >= 0.95`, the item becomes `watched` with `completed_reason: "finished"` and `completed_at` set (only if not already watched).
- A watched item stays watched when later progress is lower (rewatching does not reopen it). Use `reopen`.
- The saved position is whatever the client last sent (it may move backwards).

Response: the updated video summary object, plus `"auto_completed": true|false`.

### POST /api/videos/{id}/watched

The explicit "Watched / Done" button. Body optional: `{"reason": "marked_watched" | "finished"}`.
Default reason: `finished` if saved `progress >= 0.95`, otherwise `marked_watched`.
Idempotent: calling it on a watched item keeps the original `completed_reason` and `completed_at`.

Response: the updated video summary object.

### POST /api/videos/{id}/reopen

Undo watched: moves a watched item back to `in_progress` (or `unread` if `current_time_sec` is 0) and clears completion. The saved position is kept. Idempotent on non-watched items.

Response: the updated video summary object.

### POST /api/videos/{id}/archive-plex

Queues an asynchronous max-quality download into `PLEX_X_VIDEOS_DIR`.
Filename: `<YYYY-MM-DD>_<handle>_<id>.mp4` where the date is the post's `published_at` date (UTC) and the handle is sanitized to `[A-Za-z0-9_]`.
The download goes to `<name>.mp4.part` and is renamed when complete.

- `202 Accepted` with the video summary (`plex_status: "queued"`) when newly queued or retried after `failed`.
- `200 OK` with the current summary when already `queued`, `downloading` or `saved` (idempotent).
- `404 not_found` for unknown id. `503 archive_unavailable` if archiving is disabled (`PLEX_ARCHIVER=off`).

State flow: `none -> queued -> downloading -> saved | failed`; `failed -> queued` on retry.
On server start, items left `queued`/`downloading` by a restart are re-queued.

Optional companion: `GET /api/videos/{id}/plex` returns `{"id", "plex_status", "plex_path", "plex_error", "plex_saved_at", "plex_bytes", "plex_filename"}` for lightweight polling.

### GET /api/history

Query: `limit` (default 50, max 500), `offset`, `reason` (`finished` | `marked_watched`).
Watched items, newest `completed_at` first.

```json
{
  "items": [ /* video summary objects, all status "watched" */ ],
  "total": 1,
  "limit": 50,
  "offset": 0,
  "by_month": [{"month": "2026-12", "saved": 14, "watched": 1, "finished": 1, "marked_watched": 0, "saved_to_plex": 1}]
}
```

`by_month.saved` counts items by `bookmarked_at` month; `watched` by `completed_at` month; `saved_to_plex` by `plex_saved_at` month.

### GET /api/stats

```json
{
  "total_saved": 14,
  "watched": 1,
  "finished": 1,
  "marked_watched": 0,
  "in_progress": 1,
  "unread": 12,
  "completion_rate": 0.0714,
  "total_watch_time_sec": 463.0,
  "total_duration_sec": 21000.5,
  "remaining_sec": 20000.0,
  "saved_to_plex": 1,
  "plex_counts": {"none": 13, "queued": 0, "downloading": 0, "saved": 1, "failed": 0},
  "in_folder_now": 14,
  "removed_from_folder": 0,
  "last_sync_at": "2026-12-27T15:30:00Z",
  "recent_watched": [ /* up to 10 video summary objects */ ],
  "by_month": [{"month": "2026-12", "saved": 14, "watched": 1, "finished": 1, "marked_watched": 0, "saved_to_plex": 1}]
}
```

- `total_saved`: every video ever synced from the folder, including ones later removed from it.
- `completion_rate` = `watched / total_saved` (0 when nothing saved), rounded to 4 decimals.
- `total_watch_time_sec`: sum over all videos of the furthest playback position reached (`max_time_sec`), where a video completed with `finished` counts its full duration. Rounded to 3 decimals.
- `remaining_sec`: sum of `duration_sec - current_time_sec` (floored at 0) over items not watched.

## Static PWA

The server serves `FRONTEND_DIR` (or `STATIC_DIR`) at `/` with SPA fallback to `index.html`.
If neither is set and `../frontend/index.html` exists, that directory is served. `/api/*` always takes precedence,
including over a static `frontend/api/health` fallback file. Range requests are supported for media files.

## Configuration (environment)

| Var | Default | Meaning |
| --- | --- | --- |
| `PORT` | `8790` | listen port (Folio uses 8789) |
| `BIND` | `127.0.0.1` | listen address |
| `DB_PATH` | `./data/reel.sqlite` | SQLite file (`:memory:` allowed) |
| `SYNC_PROVIDER` | `fixture` | `fixture` or `xapi` |
| `FIXTURE_PATH` | `./fixtures/to-watch.fixture.json` | fixture file |
| `SEED_ON_START` | `1` | run one sync at startup when the DB is empty |
| `FRONTEND_DIR` / `STATIC_DIR` | auto `../frontend` if it has `index.html` | optional PWA directory |
| `API_TOKEN` | unset | required for a non-loopback bind unless `ALLOW_INSECURE_LAN=1` |
| `ALLOW_INSECURE_LAN` | unset | allow an unauthenticated non-loopback bind |
| `TRUSTED_ORIGINS` | unset | extra CORS origins |
| `ALLOWED_HOSTS` | unset | extra Host header values |
| `ARCHIVE_MAX_BYTES` | `8589934592` | maximum archived download size |
| `MEDIA_CACHE_DIR` | `./data/media-cache` | directory for cached thumbnails |
| `X_USER_ID` | `<your X user id>` | your numeric X user id (required for `xapi`) |
| `X_FOLDER_ID` | `1000000000000000002` | "To watch" bookmark folder id (required for `xapi`) |
| `X_ACCESS_TOKEN` | unset | OAuth2 user token for `xapi` provider (`bookmark.read tweet.read users.read`, plus `offline.access` to refresh) |
| `X_REFRESH_TOKEN`, `X_CLIENT_ID`, `X_CLIENT_SECRET` | unset | optional refresh |
| `PLEX_ARCHIVER` | `mock` | `mock` (writes a small placeholder file), `direct` (HTTP GET of the highest-bitrate MP4, falls back to `yt-dlp` on the post URL), `ytdlp` (`yt-dlp` on the post URL, best MP4), `off` |
| `PLEX_X_VIDEOS_DIR` | `./data/plex-x-videos` | destination folder for archived videos |
| `YTDLP_PATH` | `yt-dlp` | yt-dlp binary |
| `ARCHIVE_WORKERS` | `1` | concurrent archive downloads |
