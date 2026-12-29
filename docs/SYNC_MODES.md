# Sync modes

Folio and Reel support three ways to get bookmarks in. All three keep reading progress, done/watched status, and playback positions.

## 1. JSON seed import

Works immediately, with no API keys.

Each image bundles a synthetic sample seed. To use your own:

1. Produce a seed file in the app's schema ([AGENTS.md](../AGENTS.md#seed-schemas)). Any bookmark export or script can do this, as long as the JSON matches.
2. Either replace `folio/sample-seed.json` or `reel/sample-seed.json` and rebuild, or push the file with `POST /api/sync/seed` (mode 3 uses the same endpoint).

Folio seed: an object with an `items` array of articles.
Reel seed: an object with `folder_ids` and `posts` in the X API v2 response shape.

A seed is a full snapshot. Items that disappear from a later snapshot are marked as no longer in the folder, but their saved state stays.

## 2. Direct X API OAuth 2.0 sync

The server pulls your bookmark folder from the X API itself.

Requirements:

- An X developer app with OAuth 2.0 user tokens.
- Scopes: `bookmark.read`, `tweet.read`, `users.read`, plus `offline.access` if you want automatic refresh.
- Your numeric user id and the bookmark folder id.

Folio example:

```yaml
environment:
  SYNC_PROVIDER: "xapi"
  X_USER_ID: "<your numeric user id>"
  X_FOLDER_ID: "<your To read folder id>"
  X_ACCESS_TOKEN: "<access token>"
  X_REFRESH_TOKEN: "<refresh token>"
  X_CLIENT_ID: "<client id>"
  X_CLIENT_SECRET: "<client secret, if your app has one>"
```

Reel uses the same variables, with your "To watch" folder id.

X rotates refresh tokens. When a refresh returns a new pair, the app saves it in its SQLite database and uses the saved pair on the next start, so the token in the environment can go stale without breaking sync. Keep `/data` on a volume so those saved tokens survive.

Tapping Sync calls `POST /api/sync`, which fetches the folder. `{"full": true}` refetches content for every item.

X API access is subject to X's current pricing and rate limits.

## 3. On-demand webhook + push sync

For people who already have an automation or agent that can read their bookmarks, and who would rather not use paid X API calls.

```
You tap Sync
   │
   ▼
Folio / Reel ── HMAC-signed webhook ──▶ your automation
                                          │ fetches the folder
                                          ▼
Folio / Reel ◀── POST /api/sync/seed ─────┘  (Authorization: Bearer <SYNC_PUSH_TOKEN>)
```

Configure:

| Variable | Meaning |
| --- | --- |
| `SYNC_WEBHOOK_URL` | Automation endpoint that receives the sync request. Must be HTTPS, except loopback or `ALLOW_INSECURE_WEBHOOK=1` |
| `SYNC_WEBHOOK_SECRET` | Shared secret used to sign the webhook |
| `SYNC_PUSH_TOKEN` | Bearer token the automation uses to push the seed |

Webhook request:

```http
POST <SYNC_WEBHOOK_URL>
Content-Type: application/json
X-Folio-Signature: t=<unix>,v1=<hex hmac-sha256>     # Reel: X-Reel-Signature

{"source":"folio","folder_id":"<folder id>","triggered_at":<unix>}
```

The signature is computed over `<t>.<raw body>`, the same pattern Stripe uses. Verification code is in [AGENTS.md](../AGENTS.md#6-webhook-signature-mode-3).

Push the result with [examples/push-seed.sh](../examples/push-seed.sh):

```bash
PUSH_TOKEN="$SYNC_PUSH_TOKEN" examples/push-seed.sh folio ./to-read-live-seed.json
PUSH_TOKEN="$SYNC_PUSH_TOKEN" REEL_URL=http://localhost:8790 examples/push-seed.sh reel ./to-watch.live.json
```

If the apps are reachable only through a reverse proxy that requires client certificates, set `MTLS_CERT` and `MTLS_KEY` (and optionally `MTLS_CACERT`). A generic proxy snippet is in [examples/Caddyfile.mtls.snippet](../examples/Caddyfile.mtls.snippet).

Behaviour notes:

- Repeated Sync taps within 20 seconds do not send a second webhook.
- Folio's refresh when the app opens uses `POST /api/sync?local=1`, which never fires the webhook. Reel does not sync when opened.
- If the webhook secret is missing while a webhook URL is set, Sync returns an error instead of sending an unsigned request.
- Webhook requests do not follow redirects.
