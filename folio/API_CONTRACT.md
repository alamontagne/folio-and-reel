# Folio: X "To read" reader API contract (v1)

HTTP API served by the Folio backend (`folio/backend`, Rust + SQLite) and used by the Folio PWA (`folio/frontend`).

- Base path: `/api`
- Content type: `application/json; charset=utf-8` for every `/api` response
- Timestamps: RFC 3339 UTC strings, e.g. `2026-12-23T15:46:07Z`
- IDs: the X post ID as a string (e.g. `"1900000000000000101"`). Stable across syncs.
- CORS: `Access-Control-Allow-Origin` is echoed only for the same origin or an origin listed in
  `TRUSTED_ORIGINS`. Cross-origin browser reads are not allowed by default. Methods
  `GET, POST, PATCH, OPTIONS`; headers `Content-Type, Authorization`. `OPTIONS` returns `204`.
- Auth: `API_TOKEN` is required when `BIND` is not loopback, unless `ALLOW_INSECURE_LAN=1`.
  When a token is set, every `/api/*` request except `GET /api/health`, `POST /api/sync/seed`,
  and `OPTIONS` must send `Authorization: Bearer <token>`.
- Errors: non-2xx responses are `{"error": {"code": "<snake_case>", "message": "<human text>"}}`.
  Codes: `not_found` (404), `bad_request` (400), `unauthorized` (401), `method_not_allowed` (405),
  `sync_failed` (502), `internal` (500).

## Enums

| Field | Values |
| --- | --- |
| `status` | `unread` (never opened), `reading` (progress saved, not done), `done` |
| `completed_reason` | `finished` (reached the end, `scroll_progress >= 0.98`), `marked_done` (pressed Read / Done), or `null` |
| `content_type` | `x_article` (X Article), `long_post` (note post over 280 chars), `post` (short post), `external_link` (short/long post whose main content is a linked web page), `thread` (reserved; not produced by Pass 1) |

## Article summary object (list rows)

Returned by `GET /api/articles` and inside history.

```json
{
  "id": "1900000000000000101",
  "title": "The quiet case for boring infrastructure",
  "author_name": "Mara Ellison",
  "author_handle": "maraellison",
  "published_at": "2026-12-21T13:10:00Z",
  "bookmarked_at": "2026-12-27T13:55:00Z",
  "bookmarked_at_estimated": true,
  "word_count": 412,
  "read_time_min": 2,
  "needs_summary_popup": false,
  "short_summary": null,
  "scroll_progress": 0.42,
  "scroll_y": 5310,
  "paragraph_index": 8,
  "status": "reading",
  "completed_reason": null,
  "completed_at": null,
  "source_url": "https://x.com/maraellison/status/1900000000000000101",
  "external_url": null,
  "content_type": "x_article",
  "preview": "Reliability rarely comes from cleverness. The systems that stay up…",
  "in_folder": true
}
```

Notes:
- `bookmarked_at`: the X API does not return when a post was bookmarked, and the folder endpoint
  returns post IDs only. The backend sets `bookmarked_at` to the time it first saw the post in the
  folder and sets `bookmarked_at_estimated: true`. Items present on the very first sync all share
  that first-sync time; their relative order is kept in folder order (newest bookmark first, as X returns it).
- `read_time_min` = `max(1, ceil(word_count / 238))`.
- `needs_summary_popup` = `word_count >= SUMMARY_MIN_WORDS` (default `600`).
- `short_summary`: extractive, 2–3 sentences, at most ~60 words, generated at sync for items where
  `needs_summary_popup` is true; otherwise `null`.
- `preview`: first ~200 characters of the body, for list rows.
- `scroll_progress`: float 0..1. `scroll_y`: pixels, integer >= 0. `paragraph_index`: integer >= 0.
- `in_folder`: false if the post was later removed from the X folder. Reading state is kept either way.

## Endpoints

### POST /api/session

When `API_TOKEN` is set, send the token as Bearer or JSON `{"token":"..."}`. On success the response sets `folio_session` as an HttpOnly cookie. Existing Bearer clients keep working. Seed push still uses `SYNC_PUSH_TOKEN` only.

### GET /api/media?url=

Fetches an ordinary http(s) image, caches it under `MEDIA_CACHE_DIR` (default `./data/media-cache`), and serves it from this origin. Private, loopback, link-local, and LAN addresses are rejected after DNS resolution and again after redirects.

### POST /api/articles/import

Body: `{"url":"https://example.com/essay"}`. Uses the same SSRF-safe fetcher, extracts readable text, and stores the result as an `external_link` article.

### PATCH /api/articles/{id}/queue

Body fields (all optional): `pinned`, `dismissed`, `snoozed_until` (RFC 3339), `clear_snooze`. Hidden items remain listable with `status=hidden`.

### GET /api/health

```json
{"status": "ok", "service": "x-to-read", "version": "pass1-0.1.0", "impl": "go", "provider": "fixture", "articles": 12, "time": "2026-12-27T13:55:00Z"}
```

### POST /api/sync

Pulls the `"To read"` folder, adds new posts, refreshes changed content, generates summaries for
long items. Never resets reading progress or status. Body optional: `{"full": false}`.
`full: true` re-fetches content for every post in the folder; otherwise only new IDs are fetched.

```json
{
  "ok": true,
  "provider": "fixture",
  "folder_id": "1000000000000000001",
  "folder_name": "To read",
  "started_at": "2026-12-27T13:55:00Z",
  "finished_at": "2026-12-27T13:55:00Z",
  "duration_ms": 14,
  "folder_items": 4,
  "added": 4,
  "updated": 0,
  "unchanged": 0,
  "removed_from_folder": 0,
  "unavailable": [{"id": "1900000000000000199", "reason": "not_authorized"}],
  "summaries_generated": 1,
  "total_articles": 4
}
```

With the fixture provider, repeated syncs are idempotent (`added: 0`).

### GET /api/articles

Query:
- `status`: `unread` | `reading` | `done` | `all` | `open` (unread + reading). Default `all`.
- `sort`: `published_at` (default) | `bookmarked_at` | `title` | `read_time_min` | `progress`.
- `order`: `desc` (default) | `asc`.
- `limit`: 1..500, default 100. `offset`: default 0.
- `content_type`: optional filter, one of the enum values.
- `q`: optional case-insensitive substring over title, author and body.

```json
{
  "items": [ /* article summary objects */ ],
  "total": 4,
  "limit": 100,
  "offset": 0,
  "sort": "published_at",
  "order": "desc",
  "status": "all",
  "counts": {"unread": 3, "reading": 1, "done": 0, "all": 4}
}
```

`counts` covers the whole library regardless of the `status` filter.

### GET /api/articles/{id}

Article summary fields plus:

```json
{
  "id": "…",
  "…": "all summary fields",
  "lang": "en",
  "body_text": "plain text with paragraphs separated by \n\n",
  "blocks": [
    {"type": "paragraph", "text": "…"},
    {"type": "heading", "text": "…"},
    {"type": "list_item", "text": "…"},
    {"type": "quote", "text": "…"},
    {"type": "image", "media_key": "3_…", "url": null, "alt": null}
  ],
  "links": [{"url": "https://…", "label": "example.com/…"}],
  "quoted_post": {"id": "…", "author_handle": "…", "text": "…"} ,
  "media": [{"media_key": "…", "type": "photo", "url": "https://pbs.twimg.com/…"}],
  "paragraph_count": 64,
  "last_read_at": "2026-12-27T14:02:11Z",
  "prev_id": "…",
  "next_id": "…"
}
```

- `blocks` is the formatted body for rendering; `paragraph_index` in progress refers to the index in `blocks`.
- `quoted_post` is `null` when the post quotes nothing.
- `prev_id` / `next_id` are neighbours in `published_at desc` order (`null` at the ends).
- Unknown id: `404 not_found`.

### PATCH /api/articles/{id}/progress

Body (all optional, at least one required):

```json
{"scroll_progress": 0.42, "scroll_y": 5310, "paragraph_index": 18}
```

Rules:
- `scroll_progress` must be within 0..1 (values are clamped if slightly outside by <0.001, else 400).
- Saving progress > 0 on an `unread` item moves it to `reading`.
- If `scroll_progress >= 0.98`, the item becomes `done` with `completed_reason: "finished"` and `completed_at` set (only if not already done).
- A done item stays done when later progress is lower (re-reading does not reopen it).
- Progress may move backwards (the saved position is whatever the client last sent).

Response: the updated article summary object, plus `"auto_completed": true|false`.

### POST /api/articles/{id}/done

The explicit "Read / Done" button. Body optional: `{"reason": "marked_done" | "finished"}`.
Default reason: `finished` if saved `scroll_progress >= 0.98`, otherwise `marked_done`.
Idempotent: calling it on a done item keeps the original `completed_reason` and `completed_at`.

Response: the updated article summary object.

Optional companion: `POST /api/articles/{id}/reopen` moves a done item back to `reading` (or `unread` if progress is 0) and clears completion. Not required by the brief; included for undo.

### GET /api/history

Query: `limit` (default 50, max 500), `offset`, `reason` (`finished` | `marked_done`).
Completed items, newest `completed_at` first.

```json
{
  "items": [ /* article summary objects, all status "done" */ ],
  "total": 3,
  "limit": 50,
  "offset": 0,
  "by_month": [{"month": "2026-12", "saved": 4, "completed": 3, "finished": 2, "marked_done": 1}]
}
```

`by_month.saved` counts items by `bookmarked_at` month; `completed` by `completed_at` month.

### GET /api/stats

```json
{
  "total_saved": 4,
  "completed": 0,
  "finished": 0,
  "marked_done": 0,
  "reading": 1,
  "unread": 3,
  "completion_rate": 0.0,
  "in_folder_now": 4,
  "removed_from_folder": 0,
  "words_completed": 0,
  "words_remaining": 1640,
  "read_minutes_remaining": 7,
  "by_content_type": {"x_article": 2, "long_post": 2, "post": 0, "external_link": 0},
  "last_sync_at": "2026-12-27T13:55:00Z",
  "recent_completed": [ /* up to 10 article summary objects */ ],
  "by_month": [{"month": "2026-12", "saved": 4, "completed": 3, "finished": 2, "marked_done": 1}]
}
```

`completion_rate` = `completed / total_saved` (0 when nothing saved), rounded to 4 decimals.
`total_saved` counts every item ever synced from the folder, including ones later removed from it.

## Static PWA

If `STATIC_DIR` is set, the server serves that directory at `/` (SPA fallback to `index.html`),
so the PWA and API can share one origin on one host. `/api/*` always takes precedence.

## Configuration (environment)

| Var | Default | Meaning |
| --- | --- | --- |
| `PORT` | `8789` | listen port |
| `BIND` | `127.0.0.1` | listen address |
| `DB_PATH` | `./data/folio.sqlite` | SQLite file (`:memory:` allowed) |
| `SYNC_PROVIDER` | `fixture` | `fixture` or `xapi` |
| `FIXTURE_PATH` | `./fixtures/to-read.fixture.json` | fixture file |
| `SEED_ON_START` | `1` | run one sync at startup when the DB is empty |
| `SUMMARY_MIN_WORDS` | `600` | summary popup threshold |
| `STATIC_DIR` | unset | optional PWA directory |
| `API_TOKEN` | unset | required for a non-loopback bind unless `ALLOW_INSECURE_LAN=1` |
| `MEDIA_CACHE_DIR` | `./data/media-cache` | directory for cached article images |
| `ALLOW_INSECURE_LAN` | unset | allow an unauthenticated non-loopback bind |
| `TRUSTED_ORIGINS` | unset | extra CORS origins |
| `ALLOWED_HOSTS` | unset | extra Host header values |
| `X_USER_ID` | `<your X user id>` | your numeric X user id (required for `xapi`) |
| `X_FOLDER_ID` | `1000000000000000001` | "To read" bookmark folder id (required for `xapi`) |
| `X_ACCESS_TOKEN` | unset | OAuth2 user token for `xapi` provider |
| `X_REFRESH_TOKEN`, `X_CLIENT_ID`, `X_CLIENT_SECRET` | unset | optional refresh (offline.access) |
