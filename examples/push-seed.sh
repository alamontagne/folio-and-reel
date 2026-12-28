#!/usr/bin/env bash
# push-seed.sh: push a seed JSON to Folio or Reel via POST /api/sync/seed.
#
# Usage:
#   push-seed.sh folio path/to/to-read-live-seed.json
#   push-seed.sh reel  path/to/to-watch.live.json
#
# Required environment:
#   PUSH_TOKEN     bearer token; must equal the app's SYNC_PUSH_TOKEN
# Optional environment:
#   FOLIO_URL      default http://localhost:8789
#   REEL_URL       default http://localhost:8790
#   MTLS_CERT      client certificate (PEM), if the reverse proxy requires mTLS
#   MTLS_KEY       client private key (PEM)
#   MTLS_CACERT    CA bundle used to verify the server (optional)
#
# The token is passed through a curl config file, so it never appears in the process list.
# Exit codes: 0 pushed (HTTP 200), 2 bad arguments or seed, 3 missing configuration, 4 push failed.
set -uo pipefail

APP="${1:-}"
SEED="${2:-}"

die() { echo "push-seed: $*" >&2; exit "${2:-1}"; }

case "$APP" in
  folio) URL="${FOLIO_URL:-http://localhost:8789}/api/sync/seed" ;;
  reel)  URL="${REEL_URL:-http://localhost:8790}/api/sync/seed" ;;
  *) die "usage: push-seed.sh folio|reel seed.json" 2 ;;
esac

[ -n "$SEED" ] && [ -r "$SEED" ] || die "seed file not readable: ${SEED:-<none>}" 2
[ -n "${PUSH_TOKEN:-}" ] || die "PUSH_TOKEN is not set" 3

# Folio seeds are an object with an "items" array.
# Reel seeds are an object with a non-empty "folder_ids" array.
python3 - "$APP" "$SEED" <<'PY' || die "seed does not match the $APP seed schema: $SEED" 2
import json, sys
app, path = sys.argv[1], sys.argv[2]
try:
    d = json.load(open(path))
except Exception:
    sys.exit(1)
if not isinstance(d, dict):
    sys.exit(1)
if app == "folio":
    sys.exit(0 if isinstance(d.get("items"), list) else 1)
sys.exit(0 if isinstance(d.get("folder_ids"), list) and d["folder_ids"] else 1)
PY

CFG="$(mktemp)"; OUT="$(mktemp)"; ERR="$(mktemp)"
trap 'rm -f "$CFG" "$OUT" "$ERR"' EXIT
chmod 600 "$CFG"
printf 'header = "Authorization: Bearer %s"\n' "$PUSH_TOKEN" > "$CFG"

TLS=()
[ -n "${MTLS_CERT:-}" ] && TLS+=(--cert "$MTLS_CERT")
[ -n "${MTLS_KEY:-}" ] && TLS+=(--key "$MTLS_KEY")
[ -n "${MTLS_CACERT:-}" ] && TLS+=(--cacert "$MTLS_CACERT")

CODE="$(curl -sS -m 60 -o "$OUT" -w '%{http_code}' "${TLS[@]}" \
  -X POST -H 'Content-Type: application/json' -K "$CFG" \
  --data-binary "@$SEED" "$URL" 2>"$ERR")"
RC=$?

if [ $RC -ne 0 ]; then
  echo "push-seed: curl failed (exit $RC): $(tr -d '\n' < "$ERR" | sed 's/Bearer [^ ]*/Bearer [redacted]/g')" >&2
  exit 4
fi

if [ "$CODE" = "200" ]; then
  python3 - "$OUT" <<'PY'
import json, sys
try:
    d = json.load(open(sys.argv[1]))
except Exception:
    print(json.dumps({"ok": True, "http": 200})); sys.exit(0)
keys = ["ok", "added", "updated", "unchanged", "removed_from_folder", "folder_items",
        "total_articles", "total_videos", "seed_items", "summaries_generated", "last_synced_at", "finished_at"]
print(json.dumps({k: d[k] for k in keys if k in d}))
PY
  exit 0
fi

echo "push-seed: HTTP $CODE from $URL" >&2
head -c 400 "$OUT" >&2; echo >&2
exit 4
