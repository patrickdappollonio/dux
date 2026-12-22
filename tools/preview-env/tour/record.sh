#!/usr/bin/env bash
# Records the home page's tour of the terminal UI and writes everything made from
# it: the recording the site plays (website/src/data/tour.json) and the still
# that README.md and the site show (assets/dux-screenshot.svg). See README.md.
set -euo pipefail

# Docker access granted by a group the session has not picked up yet: run the
# whole script again under that group.
if ! docker info >/dev/null 2>&1; then
  [ -z "${DUX_TOUR_UNDER_SG:-}" ] && command -v sg >/dev/null 2>&1 \
    || { echo "docker access denied and sg cannot help" >&2; exit 1; }
  export DUX_TOUR_UNDER_SG=1
  exec sg docker -c "$(printf '%q ' "$0" "$@")"
fi

HERE="$(cd "$(dirname "$0")" && pwd)"
ENV_DIR="$(cd "$HERE/.." && pwd)"
SRC="${DUX_SRC:-$(cd "$ENV_DIR/../.." && pwd)}"
COLS=144
ROWS=36
THEME=dux_dark
STEM=tour
OUTPUT_DIR="$ENV_DIR/shots"
mkdir -p "$OUTPUT_DIR"
rm -f "$OUTPUT_DIR/$STEM.frames.json"

echo ">> building dux (release) from $SRC"
(cd "$SRC" && cargo build --release --bin dux)
DUX_BIN="$SRC/target/release/dux"
REVISION=$(git -C "$SRC" rev-parse --short HEAD)

# The image is built only when it is missing: a build pulls its base, and the
# driver and the fake provider are mounted from this checkout, so a change to
# either needs no rebuild.
(
  cd "$ENV_DIR"
  export DUX_BIN DUX_TUI_OUTPUT_DIR="$OUTPUT_DIR" DUX_TUI_JOURNEY="$HERE/journey.js"
  docker image inspect dux-preview >/dev/null 2>&1 || docker compose --profile capture build tui-shot
  docker compose --profile capture run --rm --no-deps \
    -v "$ENV_DIR/tui-driver.js:/usr/local/bin/tui-driver.js:ro" \
    -v "$ENV_DIR/fake-agent.sh:/usr/local/bin/fake-agent:ro" \
    -e DUX_TUI_COLS="$COLS" \
    -e DUX_TUI_ROWS="$ROWS" \
    -e DUX_TUI_THEME="$THEME" \
    -e DUX_TUI_OUTPUT_STEM="$STEM" \
    -e DUX_PREVIEW_REVISION="$REVISION" \
    -e DUX_TUI_JOURNEY_NAME=tour/journey.js \
    tui-shot
)

node "$HERE/convert.js" "$OUTPUT_DIR/$STEM.frames.json" \
  "$SRC/website/src/data/tour.json" "$SRC/assets/dux-screenshot.svg"
