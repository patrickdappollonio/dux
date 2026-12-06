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
# loopback port (DUX_PORT + 6, as up.sh derives it: 8796 beside 8790).
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
PREVIEW="$(cd "$HERE/.." && pwd)"
SRC="${DUX_SRC:-$(cd "$PREVIEW/../.." && pwd)}"
WEB="$SRC/crates/dux-web/web"
PREVIEW_PORT="${DUX_PORT:-8790}"
OUT="$PREVIEW/shots/buttons"
CONTAINER_PORT=8796
PID_FILE=/tmp/buttons-vite.pid
LOG_FILE=/tmp/buttons-vite.log

fail() {
  echo "error: $1" >&2
  exit 1
}

for setting in "DUX_PORT=$PREVIEW_PORT" "DUX_BUTTONS_PORT=${DUX_BUTTONS_PORT:-unset}"; do
  case "$setting" in
    DUX_BUTTONS_PORT=unset) ;;
    *='' | *=*[!0-9]* | *=0*) fail "${setting%%=*} must be a plain decimal port number with no leading zero, got '${setting#*=}'" ;;
  esac
done
PORT="${DUX_BUTTONS_PORT:-$((PREVIEW_PORT + 6))}"
URL="http://127.0.0.1:$PORT/buttons.html"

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

# A directory's physical path, or the text as given when it does not exist here.
physical() { (cd "$1" 2> /dev/null && pwd -P) || printf '%s' "$1"; }

# The host path a mount of this stack's container comes from, or empty.
mount_source() {
  local id
  id=$(compose ps -a -q dux 2> /dev/null | head -1 || true)
  [ -n "$id" ] || return 0
  docker_cmd container inspect -f "{{range .Mounts}}{{if eq .Destination \"$1\"}}{{.Source}}{{end}}{{end}}" "$id" 2> /dev/null || true
}

# A preview brought up from another working copy would draw that copy's page, and
# restarting it would take it from whoever brought it up, so neither happens.
refuse_other_checkout() {
  local binary web
  binary=$(mount_source /usr/local/bin/dux)
  web=$(mount_source /web)
  if [ -n "$binary" ] && [ "$(physical "$(dirname "$binary")")" != "$(physical "$SRC/target/release")" ]; then
    fail "the preview on port $PREVIEW_PORT runs dux from $binary, not from this checkout ($SRC), so its page would not be this checkout's. Run this script from the checkout that owns it, or bring up a second stack from here (the README's \"A second stack beside a running one\")."
  fi
  if [ -n "$web" ] && [ "$(physical "$web")" != "$(physical "$WEB")" ]; then
    fail "the preview on port $PREVIEW_PORT serves the web sources of $web, not this checkout's ($WEB). Run this script from the checkout that owns it, or bring up a second stack from here (the README's \"A second stack beside a running one\")."
  fi
}

refuse_other_checkout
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

page_alive() {
  local pid
  pid=$(compose exec -T dux cat "$PID_FILE" 2> /dev/null | tr -d '\r\n' || true)
  # The detached start may not have written its pid yet in the first seconds. A
  # dead Vite lingers as a zombie under the container's init, so its state is read.
  case "$pid" in
    '') [ "$seconds" -lt 5 ] ;;
    *[!0-9]*) return 1 ;;
    *) compose exec -T dux awk '/^State:/ { exit ($2 == "Z") }' "/proc/$pid/status" > /dev/null 2>&1 ;;
  esac
}

# Why the page server is not alive: its pid never appeared, or the process stopped.
page_death() {
  local pid
  pid=$(compose exec -T dux cat "$PID_FILE" 2> /dev/null | tr -d '\r\n' || true)
  if [ -z "$pid" ]; then
    printf 'the process id of the page server never appeared, so it is not known to have started; it said:\n%s' "$(page_log)"
  else
    printf 'Vite stopped before it served %s; it said:\n%s' "$URL" "$(page_log)"
  fi
}

seconds=0
while ! curl -fsS -o /dev/null "$URL" 2> /dev/null; do
  page_alive || fail "$(page_death)"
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
