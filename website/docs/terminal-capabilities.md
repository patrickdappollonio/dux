---
title: Terminal capabilities
description: Present a real terminal identity to your agents so their notifications fire, forward those notifications and clipboard writes to your host terminal or browser, and make hyperlinks clickable.
group: Guides
order: 36
---

dux runs each agent inside an embedded terminal. On its own that means an agent cannot
tell what terminal it is really in, and anything it emits (a desktop notification, a
clipboard write, a clickable link) stops at dux. The `[capabilities]` section opens both
directions.

## Terminal identity

Agents decide whether to send desktop notifications by sniffing environment variables to
work out which terminal they are in. Hand one a bare, unrecognized terminal and several
agents, Claude Code among them, send nothing and say nothing about it. So dux tells the
agent what terminal it is in.

The status dux shows for a CLI that reports it does not depend on the identity. The
identity matters to the notifications you forward to your terminal or browser, and to the
status of a CLI that reports nothing; see
[Attention indicators](/docs/attention-indicators#a-cli-that-reports-nothing).

```toml
[capabilities]
terminal_identity = "auto"
```

The modes:

- **`auto`** (the default) picks per surface. In the terminal UI it
  **mirrors your real terminal**, seeing through tmux. On the headless web server, where
  there is no host terminal to mirror, it presents **ghostty**, an identity the browser
  terminal renders well.
- **`mirror`** always mirrors the real host terminal, tmux see-through included.
- **`ghostty`**, **`iterm2`**, or **`kitty`** force that identity outright.
- **`none`** presents nothing: dux neither sets nor removes a terminal identity, so the
  agent sees the identity variables dux itself was started with, alongside whatever else
  [`[agent_environment]`](/docs/configuration#which-variables-an-agent-inherits) lets
  through. What an agent makes of that depends on the terminal dux was started in: it sees
  that terminal's identity, or none at all when dux was started outside a terminal.
  Reach for this if a forced identity ever confuses a tool.

> [!NOTE]
> `kitty` also sets `TERM=xterm-kitty`, which expects the kitty terminfo entry to be
> installed. If a program misrenders under that mode, that is why. `ghostty` and
> `iterm2` leave your `TERM` alone.

### Seeing through tmux

Run dux inside tmux and the terminal an agent would otherwise detect is tmux, not the
real thing. In `auto` and `mirror`, dux presents the outer terminal (kitty, ghostty, or
iTerm2) instead. It also strips the tmux markers, so the agent emits plain escape
sequences and dux re-wraps them when forwarding.

### Plain shells get an identity too

Every shell dux opens gets the identity, agent or not, so a terminal you open for yourself
sees the same terminal an agent would. There are three kinds:

- A **companion terminal** belongs to an agent and opens in that agent's worktree.
- A **project terminal** belongs to a project and opens at its repo root.
- A **standalone terminal** belongs to nothing. It opens in your home directory, so you
  can have one before you have added a single project. Open one from the **▾** beside
  **New agent…** at the bottom of the sidebar, under **Terminals**, or from the cog menu's **New**
  submenu.

> [!NOTE]
> The standalone kind differs in its environment: the two owned kinds merge your global
> `[env]` with their project's, and a standalone terminal has no project, so it gets the
> global half and nothing else. None of the three runs a project's `startup_command` (see
> [Startup commands](/docs/startup-commands)).

Removing a project closes that project's terminals and deleting an agent closes that
agent's; neither touches one that belongs to nobody. It ends when its shell exits, when you
close it, or when dux shuts down.

Closing a terminal works like closing a terminal window: a job you disowned or started with
`nohup` keeps running. A shell that does not exit at once keeps its terminal in place as
Closing until it has (see
[A tab or terminal that is slow to close](/docs/agent-tabs#a-tab-or-terminal-that-is-slow-to-close)).
Deleting an agent together with its worktree is the exception: every job started in that
agent's terminals is stopped first, because the folder it runs in is about to be deleted.
If a job will not stop, dux keeps the worktree as it is and tells you which program is
still running.

## Forwarding what the agent emits

A real identity means agents start emitting real notifications again. These switches
decide where those go.

```toml
[capabilities]
passthrough = true                # the default
clipboard_passthrough = "focused" # the default
```

- **`passthrough`** (default `true`) is the master switch for sending an agent's notification, progress,
  and clipboard escape sequences **out of dux**. In the terminal UI that is the whole
  host forward: turn it off and your terminal receives nothing the agent emits. In the
  web UI the only thing forwarded outward is the clipboard write, so turning it off seals
  that.
- **`clipboard_passthrough`** governs clipboard writes on **both surfaces**:
  `"focused"` (only the agent tab you are looking at can write your clipboard, the safe
  default), `"always"` (any agent, background ones included), or `"off"` (never). It
  needs `passthrough = true`, and in the browser the write additionally only happens
  while the tab has focus (and lands only near a key press or click, as described
  [below](#browser-notifications-web-ui)).

Text you copy inside Grok goes by `clipboard_passthrough` too, under tmux as well as
outside it.

> [!IMPORTANT]
> `passthrough` does **not** switch off browser desktop notifications. `web_notifications`
> below is the only setting for those. Clipboard **read** requests are never forwarded on
> either surface, because the reply would be typed straight back into dux.

Which agents' notifications go out depends on the surface:

- **Terminal UI:** notifications and progress reports forward from **every** agent,
  background ones included, because a notification from an agent you are not watching is
  precisely the one you want.
- **Web UI:** only the agent whose view is open can raise a notification, and progress
  reports are not bridged at all.

In the terminal UI, Codex is the one agent whose notifications dux holds back while you
are at its tab: dux has it notify whether or not it thinks its terminal has focus, so that
dux can see its questions, and passes its notifications on to your terminal only while
nobody is at that tab, as Codex's own default does. When your own Codex config or the launch's profile sets
`tui.notification_condition`, dux leaves the setting to you and passes on what Codex
sends.

> [!WARNING]
> Under tmux, forwarded notifications reach your terminal only if tmux is told to let
> them pass:
>
> ```tmux
> set -g allow-passthrough on
> ```
>
> Without it tmux swallows the forwarded sequences and the notifications never
> arrive.

## Browser notifications (web UI)

```toml
[capabilities]
web_notifications = true   # the default
```

In the web UI there is no host terminal to forward to, so dux bridges an agent's
notifications into real browser desktop notifications. This is the web-only switch for
them, and it has no effect on the terminal UI. Two things gate them, on purpose:

1. **The dux browser window has to be backgrounded.** dux never pops a desktop
   notification while you are looking at dux. The gate is the window being hidden or
   unfocused, not which agent you have selected.
2. **You have to opt in.** dux never auto-prompts for notification permission. Open
   **Preferences…** from the cog menu and use **Enable browser notifications**, under
   **Attention and messages**, once. It
   sits under the **Desktop notifications** setting it unlocks, and appears only while
   notifications are enabled in config and your browser has not asked you yet. If you
   blocked notifications for dux earlier, the button does not come back: allow them for
   the dux page in your browser's site settings instead.

Clipboard writes work here too, under the same `clipboard_passthrough` switch: at
`"focused"` or `"always"` with the tab focused, an agent's write lands on **your**
browser's clipboard, not the server's. The browser only accepts a write within a few seconds
(about 5 in Chrome) of your last key press or click; otherwise dux shows a **Copy** button
instead. The details are in
[the workspace page](/docs/web-workspace#programs-that-write-your-clipboard).

## Clickable hyperlinks

```toml
[capabilities]
hyperlinks = true   # the default
```

Agents and plenty of CLI tools emit hyperlinks: text carrying a URL under the surface,
like a "View the PR" line that is secretly a link. With `hyperlinks` on, dux renders them
as real clickable links in the terminal UI (as long as your host terminal supports them)
and in the web terminal. The web opens only `http` and `https` links, in a fresh tab with
no way to reach back into the app.

In the terminal UI a click on a link opens it too, in the browser of the machine running
dux, and the agent never sees that click.

- **Click:** the *release* opens it. Press and let go on the same link and it opens; a sweep
  that ends anywhere else opens nothing. A sweep that ends still on the link counts as a
  click on it.
- **Select a URL** under an agent that is tracking the mouse: hold `Shift` and drag, the same
  force-a-selection gesture that works anywhere else in the pane. On dux's side `Shift` is the
  select-text modifier and never opens anything.
- **Send the click to the agent:** hold `Ctrl` to give that click to an agent that is
  tracking the mouse. With no such agent there is nothing to send it to, so `Ctrl` and a
  click opens the link like any other.
- **Your own terminal's link gesture** still works as it always did. dux holds the mouse, so
  in kitty that is `Shift` and a click.

> [!IMPORTANT]
> In the web terminal, dux is the **only** thing that opens a link. While the agent has
> mouse reporting on, a click on a link is not passed through to it, because the agent
> would open the URL on the machine running dux rather than on the device in your hand.
> Every other click still reaches the app. To give the app a particular click, hold `Cmd`
> on macOS or `Ctrl` elsewhere; dux then opens nothing.

What a drag across a link does in the web terminal depends on the app and on the
`ui.drag_selects_text` preference:

- **No app tracking the mouse:** the drag selects the text and dux opens nothing, even when
  you let go on the link you started on.
- **An app tracking the mouse, with the preference on** (the default): the drag selects the
  text, the app gets nothing, and dux opens nothing. Hold `Option` on macOS or `Shift`
  elsewhere and a drag that starts on a link goes to the app instead, as anywhere else in
  the pane. The app gets the press once the pointer moves, because until then it may still
  be a click, and a click on a link opens it even with that key held.
- **An app tracking the mouse, with the preference off:** a drag that starts on a link
  selects nothing and the app gets nothing. It counts as a click on the link when you let go
  still on that link, which opens it, and opens nothing when you let go anywhere else. Hold
  `Option` on macOS or `Shift` elsewhere while you drag to select, as anywhere else in the
  pane.

## Pasting into the terminal UI

When you paste into the terminal UI, dux routes the text to whatever currently has your
keys: a text field (a modal, a filter, the commit box, where single-line fields fold line
breaks into spaces), or the agent when its pane is what you are typing into. If the
agent's CLI has bracketed paste on, which agent CLIs do, the CLI sees a single paste
rather than a burst of keystrokes.

Otherwise the text arrives as plain typed input,
exactly as in any other terminal.

## Extended keys in the terminal UI

A classic terminal sends the same bytes for keys you think of as different: Shift-Enter and
Enter, Ctrl-i and Tab, Ctrl-Shift-l and Ctrl-l. With extended keys on, the terminal UI can tell
them apart, so:

- a binding on `ctrl-shift-l` or `ctrl-i` under `[keys]` works and stays apart from `ctrl-l`
  and Tab;
- **Shift-Enter gives the agent a new line instead of submitting**, as it does in the web UI.

The setting is `extended_keys` under `[ui]`, or **Extended keys** in the web UI's Preferences
dialog, in its **Terminal app** section:

| Value | What it does |
|---|---|
| `"auto"` | The default. dux asks your terminal whether it speaks the Kitty keyboard protocol and turns it on when it says yes. Inside tmux, dux turns on tmux's extended keys when tmux is set up for them. |
| `"on"` | Turns the Kitty keyboard protocol on without asking. Inside tmux, the same as `"auto"`, plus a warning on the status line when tmux is not set up. |
| `"off"` | Reads keys exactly as a classic terminal sends them. Nothing is switched on in your terminal or in tmux. |

A change takes effect the next time the terminal UI starts. The `input-debugging` palette
command shows what your terminal sends for each key.

> [!TIP]
> Inside tmux, dux needs a tmux that has extended keys, and this line in your `tmux.conf`:
>
> ```tmux
> set -s extended-keys on
> ```
>
> When your tmux also has the `extended-keys-format` option, whose default format dux
> cannot read, add this line too:
>
> ```tmux
> set -s extended-keys-format csi-u
> ```
>
> After reloading tmux's config, run the `force-redraw` palette command and dux checks tmux's
> settings again. When your tmux is too old to have extended keys, or one of these lines is
> missing, dux says so: on the status line with `"on"`, and in `dux.log` with `"auto"`.

> [!IMPORTANT]
> Agents and shells inside dux still receive classic keys, the bytes a classic terminal sends.
> A program cannot tell Ctrl-i from Tab or Ctrl-Shift-l from Ctrl-l: those distinctions serve
> dux's own bindings. Shift-Enter reaches a program as the same byte as Ctrl-j, so a shell
> treats it like Ctrl-j and runs the command line.

> [!IMPORTANT]
> In the windowed pane, Ctrl, Alt and Super chords (Ctrl-Enter included) still belong to dux.
> They reach the agent in fullscreen.

> [!NOTE]
> If dux is killed with `kill -9`, your terminal or tmux pane can be left with extended keys on,
> and your shell then sees escape codes for Ctrl chords. Running `reset` clears it.

## Getting a file to the agent

The other direction, getting something from your machine into the agent, is file drop and
image paste in the browser. See [Dropping and pasting files onto an agent](/docs/dropping-files).

## The fine print

> [!CAUTION]
> These are all bytes in the agent's terminal output, so a tool that prints one of these
> escape codes can forge a notification or a clipboard write. The same caveat from
> [Attention indicators](/docs/attention-indicators) applies. The blast radius is one
> notification or one clipboard write, and the clipboard default already limits writes to
> the agent you are focused on.

No single switch closes everything, because each governs a different way out. To seal
them all:

```toml
[capabilities]
terminal_identity = "none"       # present no terminal identity of dux's own
passthrough = false              # TUI: forward nothing to the host terminal
                                 # web: never mirror OSC 52 clipboard writes
clipboard_passthrough = "off"    # both surfaces: never mirror OSC 52 clipboard writes
hyperlinks = false               # both surfaces: render OSC 8 links as inert text,
                                 # with nothing left for a click to open
web_notifications = false        # web: no browser desktop notifications
```
