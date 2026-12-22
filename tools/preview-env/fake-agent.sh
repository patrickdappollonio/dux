#!/bin/sh
# A fake agent provider with deterministic screenshot fixtures. Normal preview
# use defaults to a live stream so working and idle transitions remain visible.
# Its DUX_FAKE_* variables reach it only from dux's [env] table.
fixture="${DUX_FAKE_FIXTURE:-live}"

case "$fixture" in
  steady)
    printf '%s\n' \
      'Review complete. The retry path is covered.' \
      'Files checked: src/client.rs, src/retry.rs, tests/retry.rs' \
      'Waiting for the next instruction.'
    while :; do sleep 60; done
    ;;
  working)
    printf '%s\n' \
      'Implementing bounded retries for failed API requests.' \
      '✓ Read the existing request flow' \
      '✓ Added the retry policy' \
      '→ Running focused tests'
    i=1
    while :; do
      printf '  test batch %02d passed\n' "$i"
      i=$((i + 1))
      sleep 1
    done
    ;;
  attention)
    printf '%s\n' 'Implementation is ready for review.'
    printf '\033]9;Review requested for the retry policy\007'
    while :; do sleep 60; done
    ;;
  attention-delayed)
    # The same bell, rung late, for the terminal UI. There the selected agent's
    # pane is always on screen and looking at a pane is what clears the flag, so
    # a bell rung at spawn is cleared by the very act of creating the agent. A
    # browser scene has no such problem (it relights an agent while the page is
    # on the home screen), which is why only this one waits. Long enough for a
    # journey to create the agent and move the selection off it.
    printf '%s\n' 'Implementation is ready for review.'
    sleep 20
    printf '\033]9;Review requested for the retry policy\007'
    while :; do sleep 60; done
    ;;
  blocked)
    # A CLI that reports through the status protocol (OSC 7501) that it waits on
    # the person: the tab reads Needs you until it is answered.
    printf '%s\n' 'Allow this command to run? rm -rf build/'
    printf '\033]7501;state=blocked:kind=permission\007'
    while :; do sleep 60; done
    ;;
  failed)
    # The same protocol saying the last turn failed and stopped: the tab reads
    # Failed until the CLI reports anything else.
    printf '%s\n' 'Error: the fixture dependency could not be resolved.'
    printf '\033]7501;state=error\007'
    while :; do sleep 60; done
    ;;
  failed-delayed)
    # The failure reported late, for the terminal UI, whose selected pane is
    # always in view: a failure reported at spawn is seen at once, and a seen
    # failure sorts under the working agents instead of beside the one that
    # needs you. Long enough for a journey to create the agent and move away.
    printf '%s\n' 'Error: the fixture dependency could not be resolved.'
    sleep 20
    printf '\033]7501;state=error\007'
    while :; do sleep 60; done
    ;;
  tour)
    # The home page's recorded tour (tour/journey.js). Every agent in it runs this
    # fixture, and its worktree's name, which is the agent's, picks its part. The
    # parts report through OSC 7501 so the sidebar shows the states the tour is
    # about, and they edit their worktree so the Changes pane has files. The one
    # that comes to need the person waits for the journey to create
    # /tmp/dux-tour-ask, so the moment is the journey's, not the clock's.
    E=$(printf '\033')
    say() { printf '%b\n' "$1"; sleep "${2:-0.4}"; }
    report() { printf '\033]7501;state=%s\007' "$1"; }
    case "$(basename "$PWD")" in
      retry-budget)
        # Starts its work when the journey creates /tmp/dux-tour-go, so the tour
        # opens on it reading, editing and testing rather than mid-way through.
        report working
        say "${E}[90m>${E}[0m add a bounded retry to the request path" 0
        until [ -e /tmp/dux-tour-go ]; do sleep 0.2; done
        say ""
        say "${E}[36m●${E}[0m Reading ${E}[1msrc/client.rs${E}[0m" 0.6
        say "${E}[36m●${E}[0m Reading ${E}[1mtests/client.rs${E}[0m" 0.6
        printf 'pub fn request() -> Result<(), String> {\n    retry::with_budget(3, send)\n}\n' > src/client.rs
        say "${E}[33m●${E}[0m Editing ${E}[1msrc/client.rs${E}[0m ${E}[32m+3${E}[0m ${E}[31m-1${E}[0m" 0.7
        printf 'pub fn with_budget<T>(budget: usize, call: impl Fn() -> T) -> T {\n    call()\n}\n' > src/retry.rs
        say "${E}[32m●${E}[0m Creating ${E}[1msrc/retry.rs${E}[0m" 0.7
        say "${E}[36m●${E}[0m Running ${E}[1mcargo test retry${E}[0m" 0.5
        say ""
        i=1
        while :; do
          printf '  test retry::budget_case_%02d ... %bok%b\n' "$i" "${E}[32m" "${E}[0m"
          i=$((i + 1))
          sleep 0.45
        done
        ;;
      cache-warmup)
        say "${E}[90m>${E}[0m warm the cache before the first request" 0
        say "" 0
        say "${E}[32m●${E}[0m The cache now fills on start; the first request is 4x faster." 0
        report idle
        while :; do sleep 60; done
        ;;
      dark-mode)
        report working
        say "${E}[90m>${E}[0m give the settings page a dark mode" 0.2
        say ""
        mkdir -p src/ui
        i=1
        for part in header sidebar buttons forms tables dialogs toasts charts menus tabs; do
          say "${E}[33m●${E}[0m Restyling ${E}[1msrc/ui/${part}.css${E}[0m" 0.9
          printf '.%s { color-scheme: dark; }\n' "$part" > "src/ui/${part}.css"
        done
        while :; do
          printf '  %bvisual check %02d passed%b\n' "${E}[90m" "$i" "${E}[0m"
          i=$((i + 1))
          sleep 1.1
        done
        ;;
      login-redirect)
        report working
        say "${E}[90m>${E}[0m fix the redirect loop after login" 0.2
        say ""
        say "${E}[36m●${E}[0m Reading ${E}[1msrc/client.rs${E}[0m" 0.3
        say "${E}[36m●${E}[0m Searching for ${E}[1msession_lookup${E}[0m across 42 files" 0.3
        say ""
        say "  The redirect re-reads the session on every hop, so a cold cache" 0
        say "  turns one login into three lookups that race the cookie write." 0
        until [ -e /tmp/dux-tour-ask ]; do sleep 0.2; done
        say ""
        say "${E}[33m?${E}[0m Run the migration that adds the session index?" 0
        say "    ${E}[1mnpm run db:migrate${E}[0m" 0
        say ""
        printf '  Answer: '
        report blocked:kind=permission
        read -r _answer
        report working
        say ""
        say "${E}[36m●${E}[0m Running ${E}[1mnpm run db:migrate${E}[0m" 0.5
        say "    ${E}[32m✓${E}[0m 0007_session_index applied" 0.4
        mkdir -p migrations
        printf 'CREATE INDEX sessions_by_token ON sessions (token);\n' > migrations/0007_session_index.sql
        say "${E}[32m●${E}[0m Creating ${E}[1mmigrations/0007_session_index.sql${E}[0m" 0.4
        printf 'pub fn request() -> Result<(), String> {\n    session::lookup_once()?;\n    Ok(())\n}\n' > src/client.rs
        say "${E}[33m●${E}[0m Editing ${E}[1msrc/client.rs${E}[0m ${E}[32m+3${E}[0m ${E}[31m-1${E}[0m" 0.4
        printf '#[test]\nfn login_redirects_once() {\n    assert_eq!(redirects_after_login(), 1);\n}\n' > tests/redirect.rs
        say "${E}[32m●${E}[0m Creating ${E}[1mtests/redirect.rs${E}[0m" 0.4
        say "${E}[36m●${E}[0m Running ${E}[1mcargo test redirect${E}[0m" 0.6
        say "    ${E}[32mok${E}[0m  login_redirects_once" 0.3
        say ""
        say "  One lookup per login now, and a test that fails if it ever loops." 0
        report done
        while :; do sleep 60; done
        ;;
      *)
        echo "fake-agent: the tour has no part for $(basename "$PWD")" >&2
        exit 64
        ;;
    esac
    ;;
  quit-on-command)
    # A clean exit on demand, for measuring what dux does when a provider ends
    # the way a user quitting one ends it: status 0, after real typed input.
    echo 'fake-agent: type "quit" and press Enter to end this session cleanly.'
    while IFS= read -r line; do
      case "$line" in
        quit*) exit 0 ;;
      esac
      printf 'fake-agent: you typed %s\n' "$line"
    done
    exit 0
    ;;
  failure)
    printf '%s\n' 'Error: the fixture dependency could not be resolved.' >&2
    exit 2
    ;;
  burst)
    # Measurement fixture: print a known number of lines of a known width as
    # fast as the PTY will take them, then idle. The live fixture streams at
    # under two lines a second, which is fine for looking at a working pane and
    # useless for filling a 10,000-line scrollback. Not a screenshot scene: it
    # exists so a memory measurement can put a terminal into a stated state.
    #   DUX_FAKE_BURST_LINES  how many lines to print (default 10000)
    #   DUX_FAKE_BURST_COLS   printed width of each line (default 80)
    #   DUX_FAKE_BURST_DELAY  seconds to idle first, so a measurement can put
    #                         the terminal at a chosen width before anything is
    #                         printed into it (default 0)
    lines="${DUX_FAKE_BURST_LINES:-10000}"
    cols="${DUX_FAKE_BURST_COLS:-80}"
    sleep "${DUX_FAKE_BURST_DELAY:-0}"
    awk -v n="$lines" -v w="$cols" 'BEGIN {
      filler = "abcdefghijklmnopqrstuvwxyz0123456789"
      while (length(filler) < w) filler = filler filler
      for (i = 0; i < n; i++) {
        pre = sprintf("burst %08d ", i)
        pad = w - length(pre)
        if (pad < 1) pad = 1
        printf "%s%s\n", pre, substr(filler, 1, pad)
      }
    }'
    echo "fake-agent: burst of $lines lines at $cols columns complete."
    while :; do sleep 60; done
    ;;
  live)
    i=0
    echo "fake-agent: streaming output so this session reads as Working."
    echo "fake-agent: close this tab or interrupt to return the agent to Idle."
    while true; do
      printf 'fake-agent working... line %d @ %s\n' "$i" "$(date +%H:%M:%S)"
      i=$((i + 1))
      sleep 0.6
    done
    ;;
  *)
    echo "fake-agent: unknown fixture: $fixture" >&2
    exit 64
    ;;
esac
