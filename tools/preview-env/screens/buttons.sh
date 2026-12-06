#!/usr/bin/env bash
# The web UI's button family on one page: every purpose at every size in every
# state, and the split button, drawn by the real components. The page is
# crates/dux-web/web/buttons.html, served by Vite inside the preview container
# from this checkout's web sources, so its pictures are taken in the same
# isolated environment as every other screenshot and nothing serves it on the
# host. The app's build reads index.html alone, so the page never ships.
#
#   ./buttons.sh            photograph it into ../shots/buttons/
#   ./buttons.sh --serve    serve it in the container, print its address, and stay up until Ctrl-C
#
# DUX_SRC picks the checkout (this one by default) and DUX_BUTTONS_PORT the
# loopback port (8796).
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
PREVIEW="$(cd "$HERE/.." && pwd)"
SRC="${DUX_SRC:-$(cd "$PREVIEW/../.." && pwd)}"
WEB="$SRC/crates/dux-web/web"
PORT="${DUX_BUTTONS_PORT:-8796}"
PREVIEW_PORT="${DUX_PORT:-8790}"
URL="http://127.0.0.1:$PORT/buttons.html"
OUT="$PREVIEW/shots/buttons"
CONTAINER_PORT=8796
PID_FILE=/tmp/buttons-vite.pid
LOG_FILE=/tmp/buttons-vite.log

fail() {
  echo "error: $1" >&2
  exit 1
}

case "$PORT" in
  '' | *[!0-9]* | 0*) fail "DUX_BUTTONS_PORT must be a plain decimal port number with no leading zero, got '$PORT'" ;;
esac

# The compose command and prepare_browser, shared with the scenes and checks.
# shellcheck source=preview.sh
. "$HERE/preview.sh"

answering() { curl -fsS --max-time 3 "http://127.0.0.1:$PREVIEW_PORT/api/v1/workspace" > /dev/null 2>&1; }
buttons_ready() {
  compose exec -T dux test -d /web > /dev/null 2>&1 || return 1
  local mapped
  mapped=$(compose port dux "$CONTAINER_PORT" 2> /dev/null | sed 's/.*://')
  [ "$mapped" = "$PORT" ]
}

if ! answering || ! buttons_ready; then
  echo ">> bringing the preview up with the button page's web sources mounted"
  (cd "$PREVIEW" && DUX_SRC="$SRC" ./up.sh --restart)
fi

start_page() {
  # A shoot interrupted between starting Vite and its stop left one behind.
  stop_page
  compose exec -T -d dux sh -c \
    "cd /web && exec node ./node_modules/vite/bin/vite.js --configLoader runner --config src/gallery/vite.buttons.config.mjs > $LOG_FILE 2>&1 & echo \$! > $PID_FILE"
}

stop_page() {
  local pid cmd
  pid=$(compose exec -T dux cat "$PID_FILE" 2> /dev/null | tr -d '\r\n' || true)
  case "$pid" in
    '' | *[!0-9]*) ;;
    *)
      cmd=$(compose exec -T dux cat "/proc/$pid/cmdline" 2> /dev/null | tr '\0' ' ' || true)
      case "$cmd" in
        *vite.js*) compose exec -T dux kill "$pid" > /dev/null 2>&1 || true ;;
      esac
      ;;
  esac
  compose exec -T dux rm -f "$PID_FILE" "$LOG_FILE" > /dev/null 2>&1 || true
}

page_log() { compose exec -T dux cat "$LOG_FILE" 2> /dev/null | tail -5 || true; }

trap stop_page EXIT
start_page

seconds=0
while ! curl -fsS -o /dev/null "$URL" 2> /dev/null; do
  seconds=$((seconds + 1))
  if [ "$seconds" -ge 60 ]; then
    fail "Vite did not serve $URL within a minute: $(page_log)"
  fi
  sleep 1
done

if [ "${1:-}" = "--serve" ]; then
  echo "open $URL (a window narrower than the phone breakpoint shows the phone layout)"
  echo "Ctrl-C stops the server inside the preview container"
  trap 'exit 0' INT TERM
  while :; do sleep 60; done
fi

prepare_browser
mkdir -p "$OUT"
node "$HERE/buttons.js" "$URL" "$OUT"
