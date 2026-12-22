#!/usr/bin/env bash
# Build the dux binary on the host, then bring up the isolated preview container.
# DUX_SRC names the checkout; the README has the usage and the Docker-only safety rule.
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
SRC="${DUX_SRC:-$(cd "$HERE/../.." && pwd)}"
DUX_PORT="${DUX_PORT:-8790}"

# Refuse a port that is not plain decimal with no leading zero, before the release
# build: an arithmetic error under `set -e` is not fatal, and 09000 reads as octal.
require_port() {
  case "$2" in
    '' | *[!0-9]*) ;;
    0*) ;;
    *) return 0 ;;
  esac
  echo "error: $1 must be a plain decimal port number with no leading zero," >&2
  echo "       got '$2'" >&2
  exit 1
}
require_port DUX_PORT "$DUX_PORT"
if [ -n "${DUX_TUI_PORT:-}" ]; then
  require_port DUX_TUI_PORT "$DUX_TUI_PORT"
fi
if [ -n "${DUX_BUTTONS_PORT:-}" ]; then
  require_port DUX_BUTTONS_PORT "$DUX_BUTTONS_PORT"
fi

# The TUI-journey and button-page ports ride along with the web port so a second
# stack that moves DUX_PORT cannot collide; set either explicitly to break the
# pairing. screens/buttons.sh derives the button port the same way.
DUX_TUI_PORT="${DUX_TUI_PORT:-$((DUX_PORT + 208))}"
DUX_BUTTONS_PORT="${DUX_BUTTONS_PORT:-$((DUX_PORT + 6))}"
BASE_IMAGE="${BASE_IMAGE:-archlinux:latest}"
# Recorded on the image this script builds, so tui-shot.sh knows it is current.
PREVIEW_INPUTS="$(BASE_IMAGE="$BASE_IMAGE" "$HERE/ensure-image.sh" --inputs)"
# The button sample page is served from the same checkout this binary is built
# from, mounted read-only into the container.
DUX_WEB_SRC="${DUX_WEB_SRC:-$SRC/crates/dux-web/web}"

# The container's name. Resolved below, once compose can be asked which project
# this is; empty until then, which compose reads as its own default.
DUX_PREVIEW_CONTAINER="${DUX_PREVIEW_CONTAINER:-}"
project_name=""

# The screenshot switches are resolved here so both docker paths carry them; whether
# the caller set them is recorded first, because unset means whatever the stack is.
CALLER_SCREENS="${DUX_SCREENS:-}"
CALLER_NO_TAILSCALE="${DUX_NO_TAILSCALE:-}"
DUX_SCREENS="${DUX_SCREENS:-0}"
DUX_NO_TAILSCALE="${DUX_NO_TAILSCALE:-1}"

# The mount-the-host-binary path needs a Linux binary of the container's arch; on
# macOS build in-container instead (see README) rather than mount a Mach-O binary.
if [ "$(uname -s)" = "Darwin" ]; then
  echo "error: this host-build+mount path is Linux-only. On macOS, build dux" >&2
  echo "       in-container (see README 'in-container build')." >&2
  exit 1
fi

echo ">> building dux (release) from $SRC"
(cd "$SRC" && cargo build --release --bin dux)
DUX_BIN="$SRC/target/release/dux"
[ -x "$DUX_BIN" ] || { echo "error: $DUX_BIN not built" >&2; exit 1; }
echo ">> DUX_BIN=$DUX_BIN"

# Run docker directly when this shell has access, else through `sg docker`; it takes
# one command string, so arguments are requoted with printf '%q' to keep whitespace.
if docker info > /dev/null 2>&1; then
  run_docker() {
    (
      cd "$HERE"
      export DUX_BIN DUX_PORT DUX_TUI_PORT DUX_BUTTONS_PORT BASE_IMAGE PREVIEW_INPUTS DUX_SCREENS DUX_NO_TAILSCALE DUX_PREVIEW_CONTAINER DUX_WEB_SRC
      docker compose "$@"
    )
  }
  docker_raw() { docker "$@"; }
else
  run_docker() {
    local quoted
    local project=""
    quoted=$(printf '%q ' "$@")
    # Exported only when set, so an unset project keeps compose's own default
    # (this directory's name) rather than being pinned to an empty string.
    if [ -n "${COMPOSE_PROJECT_NAME:-}" ]; then
      project="export COMPOSE_PROJECT_NAME=$(printf '%q' "$COMPOSE_PROJECT_NAME") && "
    fi
    sg docker -c "cd $(printf '%q' "$HERE") && ${project}export DUX_PREVIEW_CONTAINER=$(printf '%q' "$DUX_PREVIEW_CONTAINER") DUX_BIN=$(printf '%q' "$DUX_BIN") DUX_PORT=$(printf '%q' "$DUX_PORT") DUX_TUI_PORT=$(printf '%q' "$DUX_TUI_PORT") DUX_BUTTONS_PORT=$(printf '%q' "$DUX_BUTTONS_PORT") BASE_IMAGE=$(printf '%q' "$BASE_IMAGE") PREVIEW_INPUTS=$(printf '%q' "$PREVIEW_INPUTS") DUX_SCREENS=$(printf '%q' "$DUX_SCREENS") DUX_NO_TAILSCALE=$(printf '%q' "$DUX_NO_TAILSCALE") DUX_WEB_SRC=$(printf '%q' "$DUX_WEB_SRC") && docker compose $quoted"
  }
  docker_raw() {
    local quoted
    quoted=$(printf '%q ' "$@")
    sg docker -c "docker $quoted"
  }
fi

# The container name is the one thing compose does not scope to the project, so
# derive it from the resolved project unless DUX_PREVIEW_CONTAINER names it.
if [ -z "$DUX_PREVIEW_CONTAINER" ]; then
  project_name=$(run_docker config 2> /dev/null | sed -n 's/^name: //p' | head -1)
  [ -n "$project_name" ] || { echo "error: docker compose could not resolve this stack's project" >&2; exit 1; }
  if [ "$project_name" = "preview-env" ]; then
    DUX_PREVIEW_CONTAINER=dux-preview
  else
    DUX_PREVIEW_CONTAINER="dux-preview-$project_name"
  fi
fi

# What the project's existing container was brought up with, or empty. Found through
# compose because the name is only this shell's; `|| true` tolerates no container.
running_mode() {
  local id env
  id=$(run_docker ps -a -q dux 2> /dev/null | head -1 || true)
  [ -n "$id" ] || return 0
  env=$(docker_raw container inspect -f '{{range .Config.Env}}{{println .}}{{end}}' "$id" 2> /dev/null || true)
  printf '%s\n' "$env" | sed -n "s/^$1=//p" | head -1
}

# Bringing the stack up recreates it from this shell's environment, so without this
# a plain `./up.sh --restart` would turn a screenshot stack into an ordinary preview.
carry_modes_forward() {
  local inherited
  if [ -z "$CALLER_SCREENS" ]; then
    inherited="$(running_mode DUX_SCREENS)"
    if [ -n "$inherited" ] && [ "$inherited" != "$DUX_SCREENS" ]; then
      DUX_SCREENS="$inherited"
      echo ">> carrying DUX_SCREENS=$inherited forward from the running container"
      echo "   (pass DUX_SCREENS=0 to make this an ordinary preview again)"
    fi
  fi
  if [ -z "$CALLER_NO_TAILSCALE" ]; then
    inherited="$(running_mode DUX_NO_TAILSCALE)"
    if [ -n "$inherited" ] && [ "$inherited" != "$DUX_NO_TAILSCALE" ]; then
      DUX_NO_TAILSCALE="$inherited"
      echo ">> carrying DUX_NO_TAILSCALE=$inherited forward from the running container"
    fi
  fi
}

# Answering, not merely started: a seed or page load aimed at a starting dux is a
# race nobody can see afterwards.
wait_until_answering() {
  local seconds=0
  while [ "$seconds" -lt 120 ]; do
    if curl -fsS --max-time 3 "http://127.0.0.1:$DUX_PORT/api/v1/workspace" > /dev/null 2>&1; then
      return 0
    fi
    sleep 2
    seconds=$((seconds + 2))
  done
  echo "error: dux never answered on port $DUX_PORT; try: ${COMPOSE_PROJECT_NAME:+COMPOSE_PROJECT_NAME=$COMPOSE_PROJECT_NAME }docker compose logs dux" >&2
  exit 1
}

carry_modes_forward

if [ "${1:-}" = "--restart" ]; then
  # force-recreate re-resolves the bind-mount source so the container picks up the
  # freshly built binary's new inode.
  echo ">> recreating container with the freshly built binary"
  run_docker up -d --no-build --force-recreate dux
else
  echo ">> building image + starting container"
  run_docker up -d --build
fi

wait_until_answering

echo ">> dux preview at http://127.0.0.1:$DUX_PORT (TUI-journey port $DUX_TUI_PORT)"
echo ">> container: $DUX_PREVIEW_CONTAINER${project_name:+ (compose project $project_name)}"
echo ">> logs:  ${COMPOSE_PROJECT_NAME:+COMPOSE_PROJECT_NAME=$COMPOSE_PROJECT_NAME }docker compose logs -f dux   (from $HERE)"
echo ">> shot:  ./shot.sh / home.png"
