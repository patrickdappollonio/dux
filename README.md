# dux

[![GitHub Downloads (all assets, all releases)](https://img.shields.io/github/downloads/patrickdappollonio/dux/total)](https://github.com/patrickdappollonio/dux/releases/latest) [![NPM Downloads](https://img.shields.io/npm/dm/%40patrickdappollonio%2Fdux)](https://www.npmjs.com/package/@patrickdappollonio/dux) ![GitHub License](https://img.shields.io/github/license/patrickdappollonio/dux) [![Newsletter](https://img.shields.io/badge/newsletter-subscribe-blue)](https://buttondown.com/getduxapp)

<img src="assets/dux-logo.png" width="200" align="right" />

Your AI agents deserve a proper office. **dux** (pronounced "dooks") runs multiple AI coding agents side by side, each in its own git worktree (or, for a standalone agent, in a plain folder), with companion terminals, provider tabs, macros, and a full git staging area. Drive it from a terminal, or run `dux server` and drive the same workspace from a browser, phone included, or script it from a shell with the `dux` command line.

dux runs the real CLIs in real terminals, with no protocol layer, adapter or JSON-RPC in between.

Oh, and it's fast and consumes low resources: more RAM is left for Claude, Codex or any of the other agents 👍

[![The dux terminal UI: four agents in the list on the left, two working, one idle and one that needs you; the selected agent's terminal in the middle; and the files it changed on the right.](assets/dux-screenshot.svg)](https://getdux.app/#demo)

## Why dux?

Most AI coding tools give you one agent in one directory. dux gives you **as many agents across as many worktrees as you like**, all visible at once. Spawn five agents on five branches and let them work in parallel. Fork a session to try a different approach without losing the original. Run several provider tabs inside a single agent to point, say, Claude and Codex at the very same checkout at once. Open companion terminals next to your agents for builds, tests, or just poking around.

Every agent runs through a PTY, the same pseudo-terminal your shell uses. That means the CLI tool (Claude, Codex, Copilot, Grok, OpenCode, Antigravity, or any other CLI) runs exactly like it would in your regular terminal. Your MCP servers, hooks, skills, slash commands, and permission dialogs all work. We don't mess with your setup. The one thing dux trims is the environment: an agent's CLI gets only the variables [`[agent_environment]`](https://getdux.app/docs/configuration#which-variables-an-agent-inherits) lets through, so a variable your CLI or one of its MCP servers needs may have to be named there.

## Two front ends, one workspace

dux has two front ends over one running app: a terminal UI and a web UI. Both are first class, and both are staying. They share the same projects, the same agents, the same worktrees and the same config file, so an agent you start in one is the same agent in the other.

They are not identical, on purpose. Each surface does what its medium is good at. The terminal gives you full keyboard control, rebindable keys, a command palette that knows more tricks than you do, and themes. The browser gives you reach: any device on your network, including a phone, plus editing files in the page and desktop notifications. Where a capability only makes sense on one side, it lives on one side, and the page that covers it says why.

You won't find a per-feature comparison table here, because a table like that is stale the week after it's written. The app is the reference: in the terminal, the help overlay and the command palette; in the browser, the cog menu and the row `⋯` menus.

Beside the two front ends there is a command line, for scripts and for the times a shell is quicker than a pane: `dux agents ls`, `dux agents rm`, `dux macros add` and the rest list and change the same workspace through whichever dux is running. [Command line](#command-line) has the tour.

Before you point a browser at anything: **the web UI's password is optional, and off until you set one.** [Server mode](#server-mode) explains who can get in and which shapes are safe; read it before you bind anything but loopback.

## Prerequisites

- **`git`**: dux is built around git worktrees, so git is non-negotiable. If it's not on your PATH, dux won't get very far.
- **`gh` CLI** *(optional)*: authenticate it with your GitHub account and dux can pull PR statuses, check details, and show them right in the interface (GitHub and GitHub Enterprise only; plain git works with any host). Not required, but you'll miss it once you've tried it.

Building from source instead? `cargo build` is the whole story, though it also builds the React web UI (which is compiled into the binary), so you'll want Node on your PATH. [`CONTRIBUTING.md`](CONTRIBUTING.md) has the details, including the version it needs and how to skip the web UI build if you only care about the Rust side.

## Install

dux targets macOS and Linux only. There is no native Windows build; Windows users run dux through WSL2, which is Linux.

**Homebrew (macOS and Linux):**

On macOS, Homebrew is the preferred route. This command taps the source and installs dux in one shot, because life's too short for a two-command install:

```bash
brew install patrickdappollonio/tap/dux
```

**npm:**

Install dux globally so the CLI lands on your `PATH`. Installing it as a dependency of some random project technically works, but that's not where terminal apps go to be useful:

```bash
npm install -g @patrickdappollonio/dux
dux
```

For a one-off run without keeping it around:

```bash
npx -y @patrickdappollonio/dux
```

**Shell (Linux and macOS):**

The install script sniffs out your operating system and architecture, then grabs the matching release archive. No guessing which tarball has your name on it:

```bash
curl -sSfL https://github.com/patrickdappollonio/dux/releases/latest/download/install.sh | bash
```

By default, the script installs to `~/.local/bin` if it exists and is in your `PATH`, otherwise `/usr/local/bin`. You can override the install directory or pin a specific version:

```bash
# Custom install directory
curl -sSfL https://github.com/patrickdappollonio/dux/releases/latest/download/install.sh | DUX_INSTALL_DIR=~/.bin bash

# Specific version
curl -sSfL https://github.com/patrickdappollonio/dux/releases/latest/download/install.sh | DUX_VERSION=v0.1.0 bash
```

The script checks the downloaded archive against the SHA-256 checksum published beside it and refuses to install anything if the two disagree. Releases published before checksums existed do not have one, and the script says so loudly and carries on. If the checksum cannot be *fetched* at all (no DNS, a refused connection, a TLS or proxy error) it says that instead, because a network problem on your machine is a different thing from a release without a checksum.

**Binary download:**

Grab the latest release for your platform from the [Releases](https://github.com/patrickdappollonio/dux/releases) page. Extract it, drop the `dux` binary somewhere on your `PATH`, and run it. On first launch, dux creates a fully commented config file. That file *is* the documentation.

Every release also carries a `<archive>.sha256` next to each archive and a combined `dux-checksums.txt`, both in the format `sha256sum -c` (and macOS's `shasum -a 256 -c`) reads directly.

You downloaded one archive, so check it against its own file:

```bash
# Next to the archive you downloaded
curl -sSfLO https://github.com/patrickdappollonio/dux/releases/latest/download/dux-linux-amd64.tar.gz.sha256
sha256sum -c dux-linux-amd64.tar.gz.sha256
```

`dux-checksums.txt` is the combined list of all four platforms. It is there for anyone mirroring or auditing a whole release, and `sha256sum -c` on it fails unless every one of the four archives is present in the directory:

```bash
# From a directory holding ALL four archives
sha256sum -c dux-checksums.txt
```

What that buys you: it catches a corrupt or truncated download, and it gives you a value you can compare out of band. It is not tamper protection. The checksums are unsigned and served from the same place as the archives, so anyone able to replace an archive could replace its checksum too. Signing would be the answer to that, and dux does not sign releases yet.

Whichever route you took, you start dux by typing `dux`. The first launch on a machine opens a one-time welcome screen instead of an empty sidebar, and offers to add your first project right there. [First run and what's new](#first-run-and-whats-new) has the rest.

## Documentation

The full documentation lives at **[getdux.app/docs](https://getdux.app/docs)**. The README is the tour; the docs are the reference. A sample of what they cover that this page only skims or skips:

- **Dropping and pasting files**, in the browser: drag, paste, or pick a file, and dux saves it on the server and pastes its path into the agent.
- **Theater mode and the phone shell**: the hub-and-spoke layout on a small screen, and the mode that hands the whole page to one terminal.
- **Attention indicators**: how dux shows whether an agent is working, waiting on you, failed or idle, in the sidebar, the tab strips, the browser tab and the favicon, which CLIs report it themselves, and the `track_status` switch.
- **Agent tabs**: several provider sessions inside one agent, all sharing the one worktree.
- **The in-browser editor's reach**: a real Monaco editor over any file in a worktree, with previews, path search, and diffs against `HEAD`, or rooted at a terminal's directory (no diff view there, since a plain directory has nothing committed to compare against).
- **Pull request banner settings**: including whether the banner sits above or below the terminal.
- **Naming a web instance**: `[server] title` and `favicon`, so you can tell several dux tabs apart.
- **The web password**: who is asked for it, failed sign-ins and blocked addresses, reverse proxies, Tailscale Funnel, and what a password cannot protect against.
- **The command line**: every command and flag, the output forms, the exit codes, and reaching a dux on another machine.
- **Hosting dux on the public internet**: TLS in front, with the dux password or oauth2-proxy and GitHub sign-in as the gate.
- **Known issues**: the things that look broken until you know why, such as signing in to an agent CLI from another device, and what to do about each.

## How it works

dux organizes work around **projects** (git repos) and **agents** (worktree sessions). When you create an agent, dux branches off a new git worktree so the agent has its own isolated copy of the code, which does not conflict with your main checkout or step on other agents' changes. The worktree starts from the project's leading branch, freshly fetched from `origin` while `pull_before_creating_agent_by_default` is on (it is by default). Want your half-finished edits along for the ride? Tick **Copy uncommitted changes from the project checkout** in the naming prompt (it starts unticked unless `copy_uncommitted_changes_by_default` says otherwise, and it says how many files the copy will carry, such as **(3 files)**, once dux has counted them); when your branch and `origin`'s have both moved on, that means starting from your local branch, behind `origin`, and the prompt warns you before you press create.

You can also run an agent right in a folder, where it edits the files in place with no project, no branch, no copy and no git needed: a **standalone agent**. Give it a name and let dux create a folder for it, or point it at a folder you already have. In the terminal UI it has a key of its own in the agents pane and inside the project chooser (the `?` help overlay names both, and they are rebindable), plus the `new-standalone-agent` palette command; in the browser it lives in the menu behind the **▾** beside **New agent…** at the bottom of the sidebar. On both, the folder picker lists your projects above the folder browser as shortcuts to their folders: picking one uses that folder and nothing else of the project's, so its environment variables and startup command stay out of it. Several standalone agents can share one folder, each tab with its own conversation, and starting, stopping or deleting one leaves the others running; a managed agent's worktree is the one folder a standalone agent cannot use. A folder you chose is never created, moved or removed by dux; a folder dux created can be removed with the agent when you delete it (unless you choose to keep it), and only when no other agent uses it. The branch-identity features (push, pull, fork, pull-request detection, creating an agent from a pull request) do not exist for a standalone agent, though you can still attach pull requests to it by hand using a link or `owner/repo#123`. The changes panel follows the folder: when the folder is itself a git repository you get the git changes panel; when dux created the folder and it has no git repository, both the browser and the terminal UI list the folder's files and folders under one **Files** group (reading it only while the Changes pane is on screen, with git-only actions absent and **Discard** permanently deleting after confirmation); and when you chose a folder with no git repository, the panel stays quiet. Having no project, it gets the global `[env]` table with no project overlay on top, and no startup command runs, because a startup command is a provisioning step for a worktree dux just made. In a folder you chose, the hidden upload directory dux keeps inside the folder for files you drop on the agent outlives the agent, since deleting that agent removes dux's own record and nothing of yours; remove that directory yourself if you don't want it.

Already have a Git worktree you want dux to use? In the browser, **Worktrees…** in a project's `⋯` menu lists the project's worktrees, yours in a group of their own; in the terminal UI, the `new-agent-from-worktree` palette command lets you pick a project from the chooser and then choose from its worktrees, each labelled with who made it, and the `manage-worktrees` palette command lists yours in a group of their own; on the command line, `dux agents add --project <p> --from-worktree <path>` starts an agent in one, and `dux projects worktrees ls <p>` lists them. If dux made the worktree, dux reuses it and reconnects like a continuable session; if it's one of your own, the agent runs right in it, on its branch, starting a new conversation. dux never creates, moves or removes your worktree or deletes its branch: deleting the agent, deleting or removing its project and a factory reset all leave both where they are. The project's startup command does not run there when the agent starts, so rerun it from the agent if the worktree needs it. While the folder is still that worktree, the agent has everything an agent of the project has on every surface: the project's environment, the Changes pane, pull-request detection, push, pull, fork and the startup command's rerun. Push sends the branch only to `origin` under the same name and sets nothing in git's configuration, and push and pull refuse a branch set up to go elsewhere. A worktree dux cannot tell who made gets no agent and is listed apart from both with the reason; the one kind dux lets you remove keeps its branch.

In the terminal UI, the interface has three panes:

- **Left:** one flat list of your agents and your project and standalone terminals, most-active first by default, with a search that also finds agents by pull request or repository, and a project chooser
- **Center:** the agent's live terminal (or a file diff), with its companion terminals docked underneath. Focus it and type: your keystrokes go straight to the agent or the terminal you focused, right there in the window, while dux's own shortcuts keep working around it. When the agent and its terminals share the pane, the part without focus is drawn grey and faded
- **Right:** changed files, staging, and diffs

That sort order is one setting shared by the terminal UI and the browser (activity, last updated, recently created, name, or your own hand-placed order, where a new agent or terminal row starts at the top), so whichever surface you change it on, the other follows.

Move focus between the panes with the keyboard, and resize them with keyboard or mouse. Collapse the sidebar or Changes pane when you want more room. Toggle the agent fullscreen when you want every key and every cell to belong to it. It's your layout.

You can also end an agent's session from outside its own CLI. **Detach agent…** in the agent's `⋯` menu in the browser, and the `detach-agent` palette command on the selected agent in the terminal UI, ask everything the agent is running to shut down, wait the top-level `shutdown_timeout_seconds` from your config (30 seconds by default), and force-close whatever is still there. Both confirm first and name that wait. The agent stays in your list as detached and can be resumed later, but whatever it was in the middle of is interrupted.

### Bring any CLI

Any terminal command can be a provider. The six defaults (Claude, Codex, Copilot, Grok, OpenCode, and Antigravity's `agy`) are pre-configured. In the browser, open **Configuration → Edit agent providers…** from the app menu (or **Edit agent providers…** in **Preferences…**) to add, edit, rename, delete or reset providers in place; you can also edit `config.toml` directly:

```toml
[providers.my-agent]
command = "my-cool-agent"
args = ["--some-flag"]
resume_args = ["--continue"]
```

In the browser, a provider that runs a tool dux recognises wears that tool's own mark instead of the robot; the match is on the program's file name, so it follows the command and not the name you gave the provider, and every other program keeps the robot. The header above the terminal is the exception: the robot always stands for the agent, and the mark sits beside the tool's name.

`resume_args` is your CLI's own resume flag. For a command whose conversations dux does not track, such as one of your own, when dux relaunches the provider in a worktree it has already run in, it passes those args so the CLI picks its own conversation for that directory back up. dux starts a new process that continues where the old one left off; it does not reattach to a live one. Omit `resume_args` if your CLI doesn't support resuming; dux relaunches it fresh. Two tabs of the *same* such provider can't both resume the one conversation, so only the first one up does; different providers in one agent each resume their own. A CLI whose conversations dux tracks uses them at most once, as the next paragraphs say.

A provider whose `command` dux cannot find is flagged where you choose or launch it, and on the cards that start a stopped one: an exclamation icon with a tooltip in the browser, a note on the row or a line in the prompt in the terminal UI. It is a warning only, the provider stays launchable, and dux looks again every `[ui].provider_probe_interval_secs` seconds (30 by default).

Provider blocks carry a few more keys than these: `install_hint` (what to suggest when the command isn't on your PATH), `resume_wait_timeout_ms`, `forward_scroll`, `web_dragdrop_paste` (how a dropped file's path is quoted for this CLI), `cli` (which known CLI a wrapper script runs), `track_conversations` (whether each tab of a CLI dux knows keeps its own conversation), `track_status` (whether dux shows each tab's status as its CLI reports it), and `approval_hook` (Codex only: whether dux passes Codex the hook it asks you once to approve). The [docs site](https://getdux.app/docs) covers each of them, and so do the comments in your config file.

dux can auto-reopen every agent tab that was still running when the app exited or crashed. A tab whose provider dux tracks reopens its own conversation; any other provider reopens only in an agent's first tab, and only when it has resume args. A tab you stopped, or whose program exited with status code 0, is treated as stopped on purpose and will not be reopened. The feature is off by default; enable it globally with `[ui].auto_reopen_agents = true`, opt out a project with `auto_reopen_agents = false` in its `[[projects]]` entry, or use the `toggle-project-auto-reopen-agents` and `toggle-agent-auto-reopen` palette commands for project and per-agent opt-outs.

Switch providers from the command palette. dux sticks to one agent per worktree, so provider changes happen in place:

- **`change-agent-provider`** swaps the *selected* worktree's provider on next launch. If the agent is still running, dux records your choice and warns you: the running agent keeps going until you exit and relaunch it, at which point it spawns with the new provider. dux tells you when you pick whether that relaunch will land in the provider's previous conversation or start fresh.
- **`change-default-provider`** picks the global fallback provider for *new* agent sessions in projects without a project-specific override. Existing agents keep their current provider; to move a running one, use `change-agent-provider` after stopping it.
- **`change-project-default-provider`** picks the provider future agents should use for the selected project only, or lets that project inherit the global fallback again.

Each tab of a CLI whose conversations dux tracks keeps its own conversation: it follows you when you switch conversations inside the CLI, and reopens that one conversation next time. The [supported agents](https://getdux.app/docs/supported-agents) page lists those CLIs and what each one does not follow. A second tab can't open a conversation another tab has open. If a reopen finds nothing, the tab keeps its conversation, starts nothing by itself, and offers **Try again** and **Start a new conversation**; closing a tab names the command that reopens its conversation outside dux. An agent that ran such a CLI before dux kept conversations continues its last one once with the provider's `resume_args`. Copilot is the exception: it ships without `resume_args`, because its own continue flag resumes the most recent session anywhere on your machine rather than in this directory, so a Copilot agent's earlier conversations stay in Copilot's own `/resume` list. dux writes nothing into these CLIs' own settings files, and your own settings, plugins and hooks still apply.

For every other provider, resuming is decided at launch time, per provider, and never pinned when you choose one. dux passes a provider's `resume_args` only when that provider defines them, when it has already run in this worktree, and when no other tab of the same agent is currently running or launching that same provider (two tabs of one provider would both reach for the same most-recent conversation, so the second one starts fresh). In a folder that several standalone agents share, a provider continues only when no other agent there has run it, or another provider that runs the same command or CLI; otherwise it starts fresh and says which agent is why. Tab position has nothing to do with it: whichever tab of a provider comes up on its own gets that provider's conversation. A tab you create always starts fresh, whatever else is running, because the resume slot is for tabs coming back up rather than tabs being made.

The header shows `default provider: …` when the selected project inherits the global fallback. If a project has its own override, the header shows `project provider: …`, adding `global default: …` beside it only when the two differ. It also adds `current provider: …` when the selected agent is using a different one, so you always know which CLI you're talking to.

Project-specific provider defaults are managed from inside dux with `change-project-default-provider`, which writes them to that project's `default_provider` in its `[[projects]]` entry of `config.toml`; `[defaults].provider` holds the global fallback.

If a project, agent, tab, or `[defaults].provider` names a provider that is not configured (for example after removing a `[providers.<name>]` block from `config.toml` by hand), dux does not try to run a program of that name. Instead, on config load, config reload, and agent or tab start, it falls back to the configured default provider for new agents (or `claude` if the default itself is unconfigured) and warns which provider was missing and which one it used instead.

### Startup commands

Some projects need a little ceremony before an agent is useful. JavaScript projects want `npm install`, Rust projects may want a cache warmup, and some repos come with a setup script because apparently suffering builds character. Configure a project startup command and dux runs it in each new worktree it makes for an agent, before launching the provider. An agent you start in a worktree of your own skips it, because dux leaves your worktree as it is.

```toml
[[projects]]
id = "00000000-0000-0000-0000-000000000000"
path = "$HOME/projects/web-app"
name = "web-app"
env = { EDITOR = "true", API_KEY = "${FOOBAR_API_KEY}" }
startup_command = """
npm install
npm run build:types
ln -sfn "$DUX_WORKTREE_PATH/.env.local" .env
"""

[startup_command_terminal]
command = "$SHELL"
args = ["-l", "-c"]
```

You can edit the command from the palette with `configure-startup-command`, or keep it in `config.toml` with the rest of your project intent. The editor takes several lines, and dux passes the whole block as one script string to your configured shell, and shells already know that newlines separate commands. Put `npm install`, symlink setup, cache priming, or whatever tiny ritual your repo demands in there.

Global env goes in the top-level `[env]` table and applies to every project:

```toml
[env]
EDITOR = "true"
API_KEY = "${FOOBAR_API_KEY}"
```

Project `env` values override global keys, because sometimes one repo deserves special treatment and the rest of your machine should not have to hear about it. Edit the global set from the palette with `configure-global-env`, and edit the selected project with `configure-project-env`.

An agent's CLI does not inherit everything dux was started with: the `[agent_environment]` table in `config.toml` says which groups of variables pass, and `passthrough` names the rest. The [configuration docs](https://getdux.app/docs/configuration#which-variables-an-agent-inherits) have the groups, and the `show-held-back-variables` palette command lists the names dux held back from a running agent, never their values.

Project paths support `$HOME`, `${HOME}`, and `~` so the file can travel between machines without hardcoding your username like a tiny portability crime. Env values reach new agents, companion terminals, and startup commands. Values support the same `$VAR` and `${VAR}` expansion, so `API_KEY = "${FOOBAR_API_KEY}"` copies a secret from the parent environment while `EDITOR = "true"` can keep agents out of interactive editors. A terminal or agent may still start a shell that evaluates your profile files again; if those files reconfigure the same variables, dux cannot prevent that. Write shell defaults so they keep incoming values when present:

```bash
export VISUAL="${VISUAL:-nvim}"
export EDITOR="${EDITOR:-$VISUAL}"
```

The startup command itself runs through your configured shell, so shell environment expansion works inside the command (`$HOME`, `${VAR}`, `$PATH`, `$EDITOR`, and friends). It runs with the agent worktree as the current directory, so relative paths point at the new checkout and normal shells report that through `$PWD`. dux also sets `DUX_PROJECT_PATH`, `DUX_WORKTREE_PATH`, `DUX_AGENT_ID`, `DUX_AGENT_BRANCH`, `DUX_PROVIDER`, and `DUX_STARTUP_COMMAND_LOG` for scripts that want to know where they are and who invited them.

If the command fails, dux still creates the agent. The failure shows in the status line, because setup scripts are allowed to be dramatic but not allowed to block the show. Use `read-startup-command-logs` to browse every run, newest first and already open on the last one, and `rerun-startup-command-on-agent` when the fix is obvious and you want the machine to try again; the browser has **Rerun startup command** in each agent's `⋯` menu, and the command line `dux agents startup rerun`.

### Macros

Tired of typing the same prompt over and over? Turn it into a macro. Macros are reusable text snippets you trigger from a quick-select bar. Search by name, pick one, and the text gets sent to the active pane.

```toml
[macros]
"Review" = { text = "review this code for bugs and security issues", surface = "agent" }
"Build" = { text = "cargo build --release 2>&1", surface = "terminal" }
"Ship it" = { text = "run all tests, fix failures, then commit", surface = "agent" }
```

Each macro can be scoped to the agent pane, the companion terminal, or both.

### Git integration

The right pane is a full git staging area. Stage and unstage files, view syntax-highlighted diffs, write your commit message, push, and pull, all without leaving dux. Want help wording it? Ask your agent in its terminal to draft the commit for you.

A folder with nothing tracked inside it, like a fresh `node_modules`, is one row with its file count rather than one row per file, the way `git status` shows it; staged whole, it stays one row. Stage or unstage the whole folder from that row, or delete its untracked files (ignored files and repositories of their own inside it are kept). Staging a folder leaves out the repositories inside it, nested clones and worktrees alike, so none is recorded as a link, and its staged row says how many it left out. Expand it to see what is inside, a level at a time: click its name in the browser, or press the diff key in the terminal UI.

**PR tracking:** With the `gh` CLI installed, dux tracks the pull requests of every branch an agent's worktree has been on, plus any you attach yourself, from any repository, and shows status pills right in the interface. An agent with several steps through them on its banner, and you can hide the ones you are done with, have dux hide the merged and closed ones while an open one is showing, or put them in your own order. Selecting or creating an agent refreshes its pull requests there and then, and a background check every few minutes picks up pushes and anything else, so the pills stay current without burning through your GitHub API quota. When you can't wait for that check, **Refresh pull request information** in the browser's pull request banner menu, or the `refresh-pull-requests` palette command in the terminal UI, asks GitHub about one agent's pull requests right away.

### Companion terminals

Each agent gets its own companion terminal: a separate shell session in the same worktree. Use it for builds, tests, git operations, or anything else you'd normally do in a terminal. You can spawn multiple companion terminals per agent.

In the terminal UI an agent's terminals dock right under it in the center pane, one numbered tab each in the dock's own strip, so the dev server stays in view while you talk to the agent. One key cycles the pane between the agent alone, the agent and its terminals split, and the terminals alone, and the `agent | split | term` control on the strip does the same with a click. Drag the divider between them to give either part more room, or all the way to an edge to show one part alone. The focus keys move focus into the dock, and while it has focus the tab keys walk its terminals and the close and fullscreen keys act on the terminal you are looking at. The `?` overlay names every key. The browser docks them the same way, with **Hide terminals** and **Maximize terminal** on the dock's strip, and a phone shows the agent or its terminals one at a time, swapped by a switch in the action flap. On both surfaces the part you are not typing in is drawn grey and faded. An agent you stopped while its terminals keep running opens on its terminal, with a band saying it is not running and how to start it.

Projects get terminals too. A **project terminal** is a plain shell opened at the project's repo root with no agent attached, handy for repo-wide chores (and, over the web UI, for reaching the machine when there is no local terminal to fall back to). Spawn one from the project's menu on either surface; removing the project closes its project terminals. On both surfaces, project and standalone terminals are rows of the agents list, sorted with the agents, and selecting one shows it in the center pane the way selecting an agent does. A terminal can hold several shells as tabs: it stays one entry of the list, and its tabs show in the same strip an agent's terminal dock uses (in the terminal UI, `add-terminal-tab` adds one and `close-terminal-tabs` closes them all).

And a **standalone terminal** belongs to nothing at all: no agent, no project. It opens in your home directory, so you can reach for one before you have added a single project. Open it from the `new-standalone-terminal` palette command in the TUI, or in the browser from the **▾** beside **New agent…** at the bottom of the sidebar, under **Terminals** (the cog menu's **New** submenu has the same entry). Its sidebar row shows the directory it opened in rather than an owner. Removing a project or deleting an agent closes their own terminals and leaves this one alone, so it ends when its shell exits, when you close it or when dux shuts down.

On both surfaces, a tab or terminal you close whose program does not exit at once stays in place reading **Closing** until it has, or until dux force-stops it after the top-level `shutdown_timeout_seconds` (30 seconds by default). Closing it again force-stops it at once, after asking, and `dux agents tabs ls` and `dux terminals ls` list it as `closing`. [A tab or terminal that is slow to close](https://getdux.app/docs/agent-tabs#a-tab-or-terminal-that-is-slow-to-close) explains the rest.

Deleting an agent with its worktree stops everything that agent started. When something else dux started still has the worktree as its current folder, say a terminal you `cd`'d into it or a helper another agent's CLI left there, dux deletes the agent, keeps the worktree for the moment and asks: it names each program and the agent or terminal it runs under (a shell and the program it is running are two), and offers to stop exactly those and delete the worktree, or to keep it. Stopping sends each program still standing there SIGTERM, waits `stop_programs_wait_seconds` (5 by default), then forces what is left. When another device is driving the agent or terminal a program runs under, the stop is refused and names that device until you take it over; when a device lost its connection while driving it a moment ago, the dialog names it and lets you stop and delete anyway. Answering on one screen, removing the worktree, or its project leaving dux, whether by removing it or by a configuration reload that drops it, closes the question on every other screen that is open, and never a question asked after it; a browser that lost its connection meanwhile asks dux about its own question when it is back and closes it when it was settled, or when dux can no longer tell and says so; stopping from a dialog whose question was settled is refused; a screen opened afterwards does not ask it again. The worktree manager asks the same question for a worktree a delete kept.

### Forking sessions

See an agent going down the wrong path? Fork it. dux creates a new worktree with the current files copied over so you can try a different approach without losing the original session. It's branching, but for your AI conversations.

### Adding projects

Point dux at any folder. A git repository joins the workspace as-is; a plain folder gets an offer to become one: dux runs `git init`, seeds a commented starter `.gitignore` for the dependency and build directories it finds (`node_modules`, `target`, and friends), creates an empty initial commit, and registers the project. Your existing files are left untouched (untracked). Folders inside an existing repository are refused with a pointer to the repository root, so projects never nest inside each other's history. In the web UI the picker can create a new folder first, which makes starting a brand-new project from a phone entirely shell-free.

Not on the machine yet? Clone it from dux: **Clone a repository…** beside Add project in the browser, or the `clone-project` palette command in the terminal UI. Paste the remote's address and dux clones its default branch, adds it as a project and starts the first agent on it, using your own git credentials and never stopping to ask for one.

### First run and what's new

The first time dux launches on a machine, it opens a one-time welcome screen instead of an empty sidebar: what a project is, what an agent is (its own git worktree, its own branch-style name), the fact that any AI CLI can be a provider, and the real path to your config file on this machine, which was written fully commented so you never have to leave it. In the terminal UI it has two buttons, add your first project or close the screen, with the website's address printed beside them and the key that closes it named on the frame. In the browser it offers **Add a project** and **Visit the website**, and you close it from its corner.

After an update, dux shows a **What's new** screen for the release you just moved to: that release's headline, its opening paragraphs, and its feature titles, plus a button to the full notes on GitHub. dux asks GitHub for the tag it is running, not for whatever is newest, so you never get shown features you don't have. The notes are fetched at launch, with no account or token involved, and a copy is kept next to your config. If the fetch can't get through, dux shows nothing and stays quiet: a failure that might clear up (offline, timeout, rate limit) leaves the version unrecorded, so the notes are waiting on a later launch that has a network. A development build never auto-shows the what's-new screen, since there's no published release to describe.

Closed one too fast? Both screens are reachable on demand: `show-welcome-screen` and `show-release-notes` in the command palette, or **Welcome screen…** and **What's new…** in the web UI's cog menu. The version you've seen is stored once and shared, so dismissing on either surface settles it for both.

Both automatic screens are opt-out:

```toml
[ui]
disable_automated_welcome_screen = false  # suppress the first-run welcome screen
disable_release_notes            = false  # suppress the what's-new screen and the launch-time fetch
```

Each one suppresses only the *automatic* appearance. `disable_release_notes` additionally skips the startup network request entirely. Opening either screen yourself still works, and the release-notes command still fetches: the setting controls the automatic screen, not what the screen is allowed to show. In the web UI both are rows in the cog menu's **Preferences…** dialog, phrased the positive way round.

### Command palette

Press the palette key and you get searchable access to every action in dux, including features that don't have dedicated keybindings. Sort agents, toggle UI elements, open the resource monitor, rename sessions, edit macros, and more. If you forget a keybinding, open the palette. Type the words in any order and only as much of each as you like: exact phrase matches come first, and anything looser the words still reach follows them in the same list.

### Server mode

Everything dux does in your terminal, it can do in a browser:

```bash
dux server
```

That serves the same workspace: the same `config.toml`, the same projects, the same agents on the same worktrees. Nothing is mirrored or re-synced, because there is nothing to mirror to. Only one dux runs against a dux directory at a time, so what the browser shows you is that same dux and the terminals it is driving, live, not a snapshot of them. Open the URL from your laptop, your phone, or a tablet on the couch. Start an agent at your desk, walk away, pick that exact session up somewhere else.

The browser can change the workspace as well as show it: attach to any agent's terminal and its provider tabs, spawn companion and project terminals, create, fork and adopt agents, stage and commit and push, review diffs, edit any file in a worktree with a real editor right in the page (your `config.toml` included), add a project by browsing the server's filesystem, and get desktop notifications when an agent wants you.

Already in the TUI with agents running? You don't need a second dux, and you couldn't have one anyway: only one dux can use your dux directory at a time, so a second one refuses to start and says another dux is already running there. The one you have can serve the browser two ways instead. Run the `start-web-server` palette command and your running TUI starts serving in place: your agents keep running, no relaunch and no lost conversations; your terminal becomes a status screen, and leaving that screen drops you back into the TUI with everything still running. Or set `serve_while_tui = true` under `[server]` (the `start-background-server` palette command does it live, and `stop-background-server` stops it again with your agents still running) and dux serves the browser *behind* the TUI, so the same workspace is on your terminal and your phone at once. The TUI then joins the same one-driver-at-a-time model the browsers use: one device drives a terminal, everyone else waits behind a card, nothing passive ever takes it away or hands it back, and a card covers any terminal that is not yours to type into, naming the device that is driving it or saying Running in the background when nobody is. Its Take over button is the one way to claim it. The terminal and the browser show the same card. The top bar says `● serving :3890` for as long as the listener is up, growing a `· 2 browsers` when browsers are on it, which is worth knowing whether or not you have set a password.

**How it binds.** By default `dux server` binds `127.0.0.1:3890` and `[::1]:3890`, loopback only, so nothing leaves the machine. Both are dux's, because `localhost` can mean either: a program already listening on either one stops dux from starting, and a machine without IPv6 uses `127.0.0.1`. If the `tailscale` CLI is around it also binds this machine's Tailscale address on the same port, so your own tailnet devices reach dux over WireGuard. On the default `tailscale = "auto"` that leg follows the interface: dux binds it whenever your tailnet address is there, drops that one listener when it goes away, and binds it again when it comes back, all while serving. Set `tailscale = "yes"` under `[server]` to look once and keep what it finds, `"no"` (or `--no-tailscale` for a single run) to skip it, and when Tailscale isn't on the machine at all dux warns and serves the configured host only. While it consults Tailscale, dux also watches for a Tailscale Funnel publishing it: with a password set, Funnel visitors get the sign-in page, and with none dux serves and warns loudly. Whenever dux cannot rule such a relay out (always on `"no"`, and while it cannot ask Tailscale), a browser on this machine is asked for the password too; the [Tailscale docs](https://getdux.app/docs/tailscale) cover how. You can change the mode while dux is serving, from the TUI palette's `set-tailscale-mode` or the browser's Preferences dialog: it moves the listener there and then and saves your choice. `--bind <ADDR:PORT>` sets an exact address and port, and it wants an IP literal and a port (`0.0.0.0:3890`, `127.0.0.1:9000`): hostnames are not resolved, and the flag may be given only once. `--port <PORT>` overrides just the port, and is ignored when `--bind` is set. A required address that can't bind is fatal and says so; the Tailscale leg failing to bind is only a warning. Both of the in-app ways, `start-web-server` and `serve_while_tui`, always serve loopback plus Tailscale and never a custom host, so reach for `dux server` when you need a specific interface. On a tailnet, `dux server` and the `start-web-server` flip also show QR codes for this machine's Tailscale IP and MagicDNS URLs, so your phone opens dux from the screen; `qr_codes = false` under `[server]` hides them.

**Who gets in.** dux is a single-tenant, trusted-access tool: one owner, one workspace, no user accounts. Everyone who gets in can drive any agent or terminal, browse the server's filesystem, edit files in your worktrees, and see every session. What decides who gets in is where you bind and, optionally, a password:

```bash
dux config set server.auth.password   # asks twice, rates it as you type, stores only a hash
```

One password for one owner, kept in `config.toml` only as an Argon2id hash. `[server.auth] require` decides who is asked for it: by default everyone except this machine and your own tailnet, or `"tailnet"` to ask your tailnet too, or `"everywhere"`, which is the one to use behind a reverse proxy. Repeated wrong guesses slow down, and an address dux can verify then lands in `blocked_addresses`, a list in your config you can edit yourself. You can change the password from the browser's Preferences too.

The safe shapes are loopback (the default), your own tailnet, or a LAN or public address with a password, ideally over HTTPS from `tailscale serve` or a proxy of your own, since dux itself serves plain HTTP and a password typed over plain HTTP can be read on the way. The shape that isn't safe is a LAN or public address with no password: anyone who can hit it gets your agents and your worktrees. dux still serves it, warns as it starts and puts a red banner in every browser (until you choose "Don't show again"), but those warnings are the only thing standing there. Don't let anyone in you wouldn't hand a shell on that machine.

Two defenses do always run, and they're about hostile web pages rather than about users: a Host-header allowlist, so a malicious site can't DNS-rebind your browser into the server, and a same-origin check on every live terminal connection and every request that changes something, so another site can't ride along. Both are automatic. This machine's own Tailscale MagicDNS name is accepted by itself (dux reads it from Tailscale and follows a tailnet rename), and when `tailscale serve --bg 3890` points at dux it picks up the `https://` URL too and lists it with the others; dux never runs that command for you. Any other name, such as a proxy hostname, goes in `allowed_hosts` under `[server]` or the host guard answers `403`, and a config reload applies a change to it with no restart.

The rest of `[server]` tunes presentation and limits: console color, the per-request access log, the shutdown grace period, and how many live connections of each kind dux accepts at once. As ever, each key explains itself inline in your config file.

### Command line

`dux` is also a command-line tool for the workspace it runs:

```bash
dux projects ls                                  # aligned table; --format json or -q for ids
dux agents add --project web --name fix-login    # waits until the agent exists, prints its id last
dux agents tabs add fix-login --provider codex   # a second provider tab in the same worktree
dux agents rm fix-login --delete-worktree        # asks first; --yes for scripts
dux terminals ls
dux macros add Review "review this diff for bugs"
dux server logs -f                               # follow server.log
dux server connections ls                        # who is connected right now
dux remote add box https://box.tailnet-name.ts.net
dux --remote box agents ls                       # the same commands, another machine
```

Projects, agents, tabs, worktrees and terminals go through the dux that is running (the terminal UI, the flip, background serving or `dux server`, whichever it is); with none running the command says so and stops, and never reads dux's database behind its back. Macros, providers, keys, themes and the global environment live in `config.toml`, so those work with dux stopped too. A change waits until it has finished, says how it went, and exits with a code a script can trust; one that would cut off somebody using an agent or a terminal is refused unless you add `--dangerously-ignore-connected`. A dux on another machine is a saved remote, signed in with its web password. There is no command to stage, commit, push, pull or discard an agent's work (no `dux agents commit`, no `dux agents push`), on purpose: the Changes pane is a convenience over git, so a script runs git in the agent's folder, which `dux agents show <agent>` prints as `worktree_path` (or `folder` for a standalone agent, which need not be a git repository). The [command-line docs](https://getdux.app/docs/command-line) cover every command, flag and exit code.

### Configuration

The config file at `~/.config/dux/config.toml` (Linux, or `$XDG_CONFIG_HOME/dux/config.toml` when you have set that variable to an absolute path) or `~/.dux/config.toml` (macOS) is exhaustively commented. Every setting is explained inline, so you should never need to leave the file to understand an option. Every keybinding is rebindable. Every pane width, scrollback limit, default provider, and startup agent reopening behavior is configurable.

```bash
dux config path          # Print the config file path
dux config get ui.theme  # Print one setting
dux config set ui.theme catppuccin_mocha   # Change one setting; a running dux reloads
dux reload               # After editing the file by hand: the running dux reads it again
dux config diff          # Show what you've changed from defaults
dux config diff --raw    # Unified diff against the default config (prints [env])
dux config reset         # Remove config, the logs (server log included) and saved remotes (keeps agents)
dux config reset --all   # Full factory reset; keeps the welcome-seen note, deletes nothing if a program dux started still runs
dux config regenerate    # Preview a fresh default config
dux config restore-docs  # Preview re-adding the comments, keeping your values
```

The resources kept in `config.toml` have commands of their own. They read the file
whether or not dux is running; a change goes through a running dux so it applies at
once, or into the file, comments kept, when dux is stopped. `--remote <name>` asks a
remote dux instead.

```bash
dux macros ls            # Also: show <name>, add <name> <text> [--surface], rm <name>
dux env ls               # Names only; --show prints the values too
dux env set API_TOKEN    # Asks for the value; --stdin reads it from a pipe. Also: rm <name>
dux providers ls         # Also: show <name>, add <name> --command <program>, edit <name>,
                         # rename <name> <new-name>, rm <name> [--default], set-default <name>
dux keys ls              # Every action, its keys, and whether you changed them
dux themes ls            # The themes the picker offers, the current one marked
```

Projects, agents, their tabs and worktrees, and terminals live in the running dux, so
their commands talk to it (over its control socket on this machine, or `--remote <name>`)
and say so when no dux is running. A change asks first (`--yes` answers for you, and is
needed without a terminal), waits until it has finished and prints how it went,
ending with the id of anything it created. The ordering commands (`dux projects move`,
`dux agents move`, `dux terminals move`, `dux agents sort` and `dux agents tabs move`)
ask the same way; each prints one sentence saying what it did, and a move that changes
nothing says so and asks nothing. A change that would cut off somebody using a terminal
is refused, naming them, unless you add `--dangerously-ignore-connected`.

```bash
dux projects ls                     # Also: show <p>, add <path> [--name] [--checkout-default] [--init], rm <p> [--delete-worktrees]
dux projects set <p> --provider codex --auto-reopen   # Also: --inherit-provider, --no-auto-reopen, --startup-command <cmd>, --no-startup-command
dux projects set-base <p> <branch>  # Switch the project's folder to a branch new agents start from; prints how the checkout ended
dux projects startup logs <p>       # The newest startup command log; also: --list, --name <log>
dux projects worktrees ls <p>       # The project's worktrees, who made each, and whether an agent can start in it
dux projects worktrees rm <p> <wt>  # Remove a worktree no agent has (never one you made); also: --delete-branch, --keep-branch (kept by default)
dux projects leftovers ls <p>       # Folders a removal left behind; also: rm <p> <folder> [--delete-branch <name>|--delete-branches]
dux projects env ls <p>             # The project's variable names; also: --show, set <p> <name> [--stdin], rm <p> <name>
dux projects move <p> <to>          # Place a project: top, bottom, up, down, or a position counted from 1
dux agents ls                       # Also: --project <p>, --worktrees
dux agents show <a>                 # Also: rename <a> <name> [--rename-branch], set <a> [--provider] [--auto-reopen|--no-auto-reopen]
dux agents add --project <p> --name feat   # Also: --existing-branch, --copy-uncommitted, --from-pr <pr> [--review-copy], --from-worktree <path>, --fork <a>, --standalone <folder> [--provider], --new-folder [--provider]
dux agents add --from-pr <url>        # No project needed: clones the repository (or adds a checkout of it) when none has it; also: --path <folder>, --review-copy
dux agents stop <a>                 # Also: start <a>; --force stops at once, or starts fresh without the conversation
dux agents recreate <a>             # Check the branch out again where a missing working copy was; also: --restart-tabs
dux agents startup rerun <a>        # Run the startup command again and print how it ended; also: startup logs <a> [--list|--name <log>]
dux agents rm <a> --delete-worktree --keep-branch   # Also: --delete-branch, --delete-other-branches, --keep-other-branches, --delete-folder, --keep-folder (a standalone agent's folder); with no branch flag only the branch dux created goes
dux agents move <a> <to>            # Place a row in the sidebar among agents and terminal rows; a real move switches the sort to manual
dux agents sort <mode>              # active, updated, created, name, name_desc, or manual
dux agents tabs ls <a>              # Also: add <a> [--provider], set <a> <tab> --provider <name>, rm|start|stop <a> <tab>, make-first <a> <tab>, move <a> <tab> <to>
dux agents prs ls <a>               # Also: attach <a> <ref>, detach|hide|unhide <a> <ref>, sort <a> auto|manual, move <a> <ref> <to>, branches <a>
dux terminals ls                    # Also: add [--agent <a> | --project <p> | --row <row>], rm <t> [--row], move <t> <to>
```

`dux config diff` is derived from the config structure rather than from a list
somebody has to remember to update, so a new setting shows up in it the day it
ships. It summarizes instead of printing two things: `[env]` reports only that it
changed, and `[[projects]]` reports only a count. That keeps tokens and local
paths out of the output, which makes the summary safe to paste into a bug report.
`--raw` is the opposite: it prints your whole config, `[env]` values and all, so
redact it before you share it.

If your `config.toml` is missing its explanatory comments,
`dux config restore-docs` puts them back without touching a single value. It
previews the change by default; `--yes` applies it and writes a timestamped
backup first.

Override the config directory with the `DUX_HOME` environment variable.

### Themes

dux writes `config.toml` the first time it launches, so theme setup starts from a real, editable file instead of a guessing game. The generated config includes `[ui].theme = "dux_dark"`, plus comments with built-in theme examples. Edit that value, or use the `change-theme` command from the palette to preview and save a theme from inside the app.

Custom themes live next to the config file:

```text
~/.config/dux/themes/my_theme.toml  # Linux
~/.dux/themes/my_theme.toml         # macOS
```

Then set:

```toml
[ui]
theme = "my_theme"
```

Theme names resolve in this order: your `themes/<name>.toml` file wins first, then the bundled `dux_dark`, then built-in [Opaline](https://github.com/hyperb1iss/opaline) themes such as `catppuccin_mocha`, `nord`, `dracula`, `gruvbox_dark`, `tokyo_night`, `solarized_dark`, `one_dark`, and `rose_pine`. If the name cannot be loaded, dux falls back to `dux_dark` and writes a warning to the log.

Themes use the [Opaline](https://github.com/hyperb1iss/opaline) TOML format. A small theme only needs semantic tokens; dux derives its app-specific `dux.*` colors from those so you do not have to define every button, gutter, and diff color by hand:

```toml
[meta]
name = "cyber_peacock"
author = "you"
variant = "dark"
description = "A vivid dark theme for dux."

[palette]
base = "#101018"
panel = "#171725"
highlight = "#24243a"
active = "#303050"
text = "#f4f7ff"
muted = "#aab2d5"
dim = "#6f7899"
accent = "#00d4ff"
accent_secondary = "#ff4fd8"
border = "#5b6ee1"
success = "#4ade80"
error = "#fb7185"
warning = "#facc15"
info = "#38bdf8"

[tokens]
"text.primary" = "text"
"text.muted" = "muted"
"text.dim" = "dim"
"bg.base" = "base"
"bg.panel" = "panel"
"bg.highlight" = "highlight"
"bg.active" = "active"
"accent.primary" = "accent"
"accent.secondary" = "accent_secondary"
"border.focused" = "border"
"border.unfocused" = "dim"
success = "success"
error = "error"
warning = "warning"
info = "info"
```

Want full control? Add explicit `dux.*` tokens. The bundled `assets/themes/dux_dark.toml` is the complete reference, including header chrome, overlays, hints, diffs, help, inputs, and PR colors. PR state colors intentionally default to GitHub-style green, purple, and red so open, merged, and closed states stay recognizable, but you can override `dux.pr_*` tokens too.

### Keybindings

All keybindings live in the `[keys]` section of the config. Key format supports single characters (`"j"`), special names (`"enter"`, `"pageup"`, `"shift-tab"`), and modifier combos (`"ctrl-d"`, `"ctrl-p"`). Each action takes an array of key combos, which replaces that action's default keys. This example rebinds two actions:

```toml
[keys]
quit = ["ctrl-q"]
open_palette = ["ctrl-p", "ctrl-space"]
```

Press `?` in the app for the full keybinding reference. The help overlay is the authoritative source. This README intentionally doesn't list individual bindings because they're yours to change.

### Logging

Logs go to `dux.log` in the config directory. Control the level in your config:

```toml
[logging]
level = "info"        # "error", "warn", "info", or "debug"
path = "dux.log"      # relative to config dir, or use an absolute path
max_bytes = 10485760  # rotate at 10 MiB; rotation is by size only, 0 never rotates
keep = 5              # rotated copies kept as dux.log.1, dux.log.2 and so on (max 1000)
compress = true       # gzip them, so they are named dux.log.1.gz and so on
```
