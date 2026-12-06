#!/usr/bin/env bash
# The web UI's button family on one page: every purpose at every size in every
# state, and the split button, drawn by the real components. The page is
# crates/dux-web/web/buttons.html, which only Vite's dev server serves (the
# app's build takes index.html alone), so it needs no container and no dux.
#
#   ./buttons.sh            photograph it into ../shots/buttons/
#   ./buttons.sh --serve    serve it, print its address, and stay up until Ctrl-C
#
# DUX_SRC picks the checkout (this one by default) and DUX_BUTTONS_PORT the
# loopback port (8796).
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
PREVIEW="$(cd "$HERE/.." && pwd)"
SRC="${DUX_SRC:-$(cd "$PREVIEW/../.." && pwd)}"
WEB="$SRC/crates/dux-web/web"
PORT="${DUX_BUTTONS_PORT:-8796}"
URL="http://127.0.0.1:$PORT/buttons.html"
OUT="$PREVIEW/shots/buttons"

fail() {
  echo "error: $1" >&2
  exit 1
}

VITE="$WEB/node_modules/.bin/vite"
[ -x "$VITE" ] || fail "the web UI's dependencies are not installed in $WEB; run npm ci there first"

if [ "${1:-}" = "--serve" ]; then
  echo "open $URL (a window narrower than the phone breakpoint shows the phone layout)"
  cd "$WEB"
  exec "$VITE" --host 127.0.0.1 --port "$PORT" --strictPort
fi

# shellcheck source=preview.sh
. "$HERE/preview.sh"
prepare_browser

LOG="$(mktemp)"
(cd "$WEB" && exec "$VITE" --host 127.0.0.1 --port "$PORT" --strictPort) > "$LOG" 2>&1 &
VITE_PID=$!
trap 'kill "$VITE_PID" 2> /dev/null || true; rm -f "$LOG"' EXIT

for _ in $(seq 1 60); do
  curl -fsS -o /dev/null "$URL" 2> /dev/null && break
  kill -0 "$VITE_PID" 2> /dev/null || fail "Vite stopped before serving the page: $(tail -5 "$LOG")"
  sleep 1
done
curl -fsS -o /dev/null "$URL" || fail "Vite did not serve $URL within a minute: $(tail -5 "$LOG")"

mkdir -p "$OUT"
node "$HERE/buttons.js" "$URL" "$OUT"
