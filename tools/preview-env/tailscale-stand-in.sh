#!/bin/sh
# A stand-in `tailscale` for containers with no tailnet: it answers the three
# questions dux asks from files, refuses everything else, and reads them each call.
dir="${DUX_FAKE_TAILSCALE_DIR:-/data/tailscale}"
case "$*" in
  "ip") cat "$dir/ip" ;;
  "status --json --peers=false" | "status --json") cat "$dir/status.json" ;;
  "serve status --json") cat "$dir/serve.json" ;;
  *)
    echo "the stand-in tailscale only answers what dux asks, not: $*" >&2
    exit 1
    ;;
esac
