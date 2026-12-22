#!/usr/bin/env bash
# Makes sure the dux-preview image is the one this checkout's Dockerfile and the
# files it copies would build, and builds it only when it is not. tui-shot.sh and
# tour/record.sh both call it, so they decide the same way.
#
#   ./ensure-image.sh            use the image when it is current, else build it
#   ./ensure-image.sh --dry-run  say what would happen and run nothing
#   ./ensure-image.sh --inputs   print the digest of the inputs, for the label (up.sh)
#
# A build reaches the network even when every layer is cached, because the base
# image has to be resolved against its registry whenever it is not on this machine.
# So a run with nothing changed must not build at all. The image carries a label
# with a digest of what it was built from (BASE_IMAGE, the Dockerfile, and each
# file the Dockerfile COPYs); the image is current when the label matches.
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
LABEL=dev.dux.preview-inputs
IMAGE="${DUX_PREVIEW_IMAGE:-dux-preview}"
DRY_RUN=0
case "${1:-}" in
  "") ;;
  --dry-run) DRY_RUN=1 ;;
  --inputs) ;;
  *) echo "usage: ./ensure-image.sh [--dry-run | --inputs]" >&2; exit 64 ;;
esac

BASE_IMAGE="${BASE_IMAGE:-archlinux:latest}"

cd "$HERE"
copied=$(awk '$1 == "COPY" { print $2 }' Dockerfile)
inputs=$( { printf 'base %s\n' "$BASE_IMAGE"; for f in Dockerfile $copied; do printf '%s ' "$f"; sha256sum < "$f"; done; } | sha256sum | cut -d' ' -f1)
if [ "${1:-}" = "--inputs" ]; then
  echo "$inputs"
  exit 0
fi

# Docker access granted by a group the session has not picked up yet: run the
# whole script again under that group.
if ! docker info >/dev/null 2>&1; then
  [ -z "${DUX_IMAGE_UNDER_SG:-}" ] && command -v sg >/dev/null 2>&1 \
    || { echo "docker access denied and sg cannot help" >&2; exit 1; }
  export DUX_IMAGE_UNDER_SG=1
  exec sg docker -c "$(printf '%q ' "$0" "$@")"
fi


built_from=$(docker image inspect "$IMAGE" --format "{{index .Config.Labels \"$LABEL\"}}" 2>/dev/null || true)
have_image=0
docker image inspect "$IMAGE" >/dev/null 2>&1 && have_image=1

if [ "$have_image" = 1 ] && [ "$built_from" = "$inputs" ]; then
  echo ">> $IMAGE is current (built from these inputs); nothing to build"
  exit 0
fi

if [ "$have_image" = 1 ] && [ -z "$built_from" ]; then
  echo ">> $IMAGE exists but records no inputs, so it is used as it is."
  echo "   Run ./up.sh once to rebuild it with its inputs recorded; the build needs the network."
  exit 0
fi

if [ "$have_image" = 1 ]; then
  echo ">> $IMAGE was built from other inputs than this checkout's Dockerfile and copied files; rebuilding."
else
  echo ">> there is no $IMAGE image; building it."
fi
if docker image inspect "$BASE_IMAGE" >/dev/null 2>&1; then
  echo "   $BASE_IMAGE is on this machine; unchanged steps come from the build cache, and a changed package step needs the network."
else
  echo "   $BASE_IMAGE is not on this machine, so this build needs the network to fetch it."
fi

if [ "$DRY_RUN" = 1 ]; then
  echo ">> dry run: would run: PREVIEW_INPUTS=$inputs docker compose --profile capture build tui-shot"
  exit 0
fi
PREVIEW_INPUTS="$inputs" docker compose --profile capture build tui-shot
