---
title: FAQ
description: Quick answers to the small questions about platforms, providers, server mode and the browser, config, themes, and keybindings.
group: Reference
order: 100
---

Short questions, short answers. When a topic deserves more, the answer links to the
page that covers it in full. Something that looks broken may already be on
[Known issues](/docs/known-issues), with the reason and what to do.

## Installing & platforms

### Does dux run on Windows?

Through WSL2, which is Linux. dux targets macOS and Linux only; there is no
native Windows build, and WSL2 is the supported way to run it on Windows.

### What does dux cost?

Nothing. It's open source under the MIT license. You bring your own AI CLIs and
whatever accounts they need.

### Does dux phone home?

dux itself sends no telemetry. It launches local CLIs in local terminals, sends no
analytics, and uploads none of your code in the background.

Two things do reach the network, and both are yours to switch off:

- **Release notes.** After an upgrade, dux fetches the release notes for the new version
  from GitHub, with no account or token. `[ui] disable_release_notes = true` skips the
  request.
- **Pull request tracking.** If you have the `gh` CLI installed and signed in, dux calls it
  to read pull request status. Without `gh`, those calls never happen.

## Agents & providers

### Which AI tools can I use?

Claude Code, Codex, OpenCode, Copilot, Grok, and Antigravity are wired in out of the box, and any
other CLI that runs an interactive session in a terminal can be added. See
[Custom CLI agents](/docs/custom-agents).

### Why was the Gemini provider removed?

[Google deprecated the Gemini CLI](https://developers.googleblog.com/an-important-update-transitioning-gemini-cli-to-antigravity-cli/),
so dux does not ship it as a built-in provider. An untouched stock `[providers.gemini]`
block is removed from your config on load, so a worktree still pinned to Gemini will not
launch: switch it to a supported provider and relaunch. If you wrote your own
`[providers.gemini]` block, dux keeps it.

### How do I add my own CLI as an agent?

Add a `[providers.<name>]` block to your config. dux runs the command in a terminal,
so it needs no adapter or protocol layer. See [Custom CLI agents](/docs/custom-agents).

### Do I have to go fullscreen to type to an agent?

No. Focusing the agent's pane is enough: what you type goes to the agent right there in
the windowed layout, while dux's own shortcuts (all modifier chords) keep working.
Fullscreen is the escape hatch for when the agent needs every key, readline
shortcuts included. The in-app help overlay shows its binding.

In the terminal UI, Tab is the exception, because it moves between panes by default. If
your agent uses Tab to autocomplete or Shift-Tab to cycle modes, set
`tab_reaches_agent = true` under `[ui]` (the web UI's Preferences has it too, as "Send Tab
to the agent") and both keys go to the agent in the windowed pane. The other keys bound to
moving between panes keep working either way; the help overlay shows which they are. In
the web UI, Tab always reaches the agent.

### The mouse wheel or PgUp won't scroll an agent. Why?

Some agents scroll their own content, Claude Code's full-screen renderer and OpenCode
included. dux detects which kind you have:

- **The agent asked for the mouse:** the wheel is forwarded to it.
- **The agent took over the whole screen:** `PgUp`/`PgDn` are forwarded to it.
- **Neither:** dux keeps its own scrollback.

Windowed or fullscreen makes no difference. `forward_scroll = true` in a
`[providers.<name>]` block sends the wheel and the page keys to the agent always;
`forward_scroll = false`, or no line at all, keeps the detection. See
[Custom CLI agents](/docs/custom-agents).

The mobile web client behaves the same by touch: over a full-screen agent, a one-finger
drag and the on-screen `PgUp`/`PgDn` buttons forward to the agent. The web always
auto-detects, so `forward_scroll` applies to the terminal UI only.

### Can I start an agent from a GitHub PR?

Yes, when the `gh` CLI is installed and authenticated. See
[Creating an agent from a GitHub PR](/docs/creating-agents#creating-an-agent-from-a-github-pr).

### Does dux work with GitLab or Bitbucket?

Yes for git, no for pull requests. Cloning a project, worktrees, agents, commit, push and
pull all work with GitLab, Bitbucket or anything else git can reach. The pull request
features (starting an agent from a pull request, the PR banner and status pill, attaching a
pull request) go through the `gh` CLI, so they cover GitHub, GitHub Enterprise included, and
nothing else. Hand dux a GitLab merge request address and it refuses, naming the host. See
[Creating an agent from a GitHub PR](/docs/creating-agents#creating-an-agent-from-a-github-pr)
and [The PR banner](/docs/web-git#the-pr-banner).

### Do agents step on each other?

No. Each agent in a project gets its own git worktree on its own branch, so two agents
on the same project never touch each other's files. Standalone agents are different: several
can share one folder, and they see and change the same files. Each tab of a CLI whose
conversations dux tracks keeps its own conversation there. See [Creating agents](/docs/creating-agents).

### Can I branch off a running agent?

Yes: fork it. dux makes a fresh worktree from the agent's current state,
uncommitted edits included. See
[Forking an existing agent](/docs/creating-agents#forking-an-existing-agent).

### Do I need the GitHub CLI?

It is optional. Install `gh` for PR tracking, creating agents from PRs, and agent-opened
PRs; skip it and dux quietly disables anything GitHub.

### Any recommended tools or MCP servers?

See [Recommended tools](/docs/recommended-tools) for providers, MCP servers,
and skills that pair well with dux.

## Server mode & the browser

### Do I have to keep a terminal open to use dux in a browser?

No. `dux server` runs the web UI on its own, with no terminal UI in front of it, so
it is happy under `systemd`, `tmux`, or anything else that keeps a process alive. See
[Server mode overview](/docs/server-mode).

### Is there a login?

An optional one: a single password for a single owner, set with
`dux config set server.auth.password`. There are no user accounts, so everyone who signs
in shares the one workspace. By default it is asked of everyone except the machine dux
runs on and your own tailnet. See [The web password](/docs/web-login).

> [!WARNING]
> Until you set it there is no password at all, and anyone who can reach the port gets
> the whole workspace, including typing into your agents. That is why dux binds
> `127.0.0.1` by default, and why it warns loudly when it is reachable beyond this machine
> without one. See [Who can get in](/docs/server-mode#who-can-get-in).

### Is server mode a hosted service? Does my code leave my machine?

Neither. There is no dux cloud and no account to make. `dux server` is the same binary
serving a web UI from your own machine, over your own network, and your repos never
leave it. Your agents' own CLIs talk to whatever AI providers they always talk to. dux
adds no traffic for your code; the only requests it makes itself are the ones listed under
[Does dux phone home?](#does-dux-phone-home).

### Can I run the terminal UI and the browser at the same time?

Yes, two ways:

- **Serve behind the terminal UI.** Set `serve_while_tui = true` under `[server]`, or run
  the `start-background-server` palette command. One dux process keeps the terminal UI in
  front of you and serves the browser behind it. One device drives a given terminal at a
  time and everybody else watches.
- **Hand the terminal over.** The `start-web-server` palette command flips a running
  terminal UI into serving the browser, and the key that leaves its status screen hands it
  back.

Your agents keep running through every one of these transitions. See
[Three ways to serve it](/docs/server-mode#three-ways-to-serve-it).

> [!IMPORTANT]
> You cannot run two dux processes against one config directory. The second one fails
> fast with an "already running" message.

### Can I reach it from my phone?

Yes. dux binds your Tailscale address by default, so any device on your tailnet can
open it, and you can turn that leg on or off while dux is serving. Read
[Reaching dux over Tailscale](/docs/tailscale) first: by default your tailnet is not
asked for a password, and a shared tailnet is wider than it sounds.

## Configuration

### Where does dux keep its config and data?

`~/.config/dux/` on Linux, `~/.dux/` on macOS. See
[where the config lives](/docs/configuration#where-it-lives).

### Is it safe to commit my config to git?

Yes. It stores portable intent, not secrets; env values stay as `${VAR}`
references. See
[environment variables and portable paths](/docs/configuration#environment-variables-and-portable-paths).

The one thing to think about is the web password: the file holds only its hash, never the
password, but anyone who can read the hash can try guesses offline. Use a long, generated
password, and keep the repository private if you can. See
[What the password cannot do](/docs/web-login#what-the-password-cannot-do).

### How do I see what I've changed, or get the latest defaults?

`dux config diff` shows your changes; `dux config regenerate` previews the latest
template. The summary holds back `[env]` values and project details, so it is
safe to share, but `dux config diff --raw` prints your whole config including
those values. See
[what `dux config diff` shows](/docs/configuration#what-dux-config-diff-shows-and-what-it-holds-back).

### How do I run setup before an agent starts?

Give the project a `startup_command`. See
[Startup commands & environment variables](/docs/startup-commands).

### What variables can my startup scripts read?

dux injects `DUX_WORKTREE_PATH` and friends into every startup command. See
[the injected variables](/docs/startup-commands#dux-injected-variables).

### What's a macro?

A reusable snippet of text you fire into an agent or a terminal with one
keystroke. See [Managing macros](/docs/macros).

## Keybindings & themes

### How do I see every keyboard shortcut?

Open the help overlay in the terminal UI. Its key is in the footer hint bar, and the
overlay is the authoritative reference. Every binding is configurable under `[keys]`;
see [keybindings](/docs/configuration#keybindings).

![The terminal UI help overlay open over the workspace, listing the global bindings with their keys.](/screens/tui-help-overlay.png)

### How do I change the theme?

Set `theme` under `[ui]`, or open the theme picker for a live preview. See
[changing the theme](/docs/themes#changing-the-theme).

### How do I create my own theme?

Drop a TOML file in your themes directory and point your config at it. See
[writing your own theme](/docs/themes#writing-your-own-theme).
