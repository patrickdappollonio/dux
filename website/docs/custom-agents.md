---
title: Custom CLI agents
description: Configure any CLI as a dux provider in config.toml, with no adapter or protocol layer to write.
group: Guides
order: 50
---

A provider is the CLI behind an agent. Claude Code, Codex, OpenCode, Copilot, Grok and
Antigravity are configured out of the box, and **any other CLI can be a provider**. Adding one takes a
config change and no code.

## The one rule

A tool can be a provider if and only if it supports **PTY mode**: an interactive
session dux can embed in a pseudo-terminal. If your CLI runs interactively in a
terminal, dux can drive it, with the same prompts, colors, and login flow it has in
your own shell.

## Editing providers in the browser

When running dux in server mode, you can manage providers without editing `config.toml` by
hand. Open the cog menu and choose **Configuration → Edit agent providers…**, or click
**Edit agent providers…** in **Preferences…**.

![The Providers dialog in the browser: the searchable list of built-in and custom providers with their icons on the left, filter tabs with counts and a New button above it, and the selected provider's configuration form on the right beside Cancel and Save.](/screens/providers-dialog.png)

- **Add, edit and duplicate:** add your own providers, duplicate an existing one as a
  starting point, or tune a built-in provider's command, arguments, resume settings, install
  hint, scrolling mode, dropped file path quoting (with a live preview), which CLI a
  wrapper runs, whether each tab keeps its own conversation, and whether its status comes
  from what the CLI reports or from the screen.
- **Built-in providers:** keep their names and cannot be deleted, mark any field that differs
  from what dux ships with, and can be put back to the shipped values from the `⋯` menu on
  their row in the list.
- **Rename and delete:** each provider's `⋯` menu sits on its row in the list. Renaming a
  provider of your own carries every project, agent and tab using it onto the new name when
  you save. Delete one with **Delete…** in the bottom bar, set apart from Cancel and Save, or
  the same item in its row's menu. Deleting one lists what uses it and moves
  those references to the default provider for new agents on save (asking you to pick a new
  default first if you are deleting the current default); a moved agent starts a new
  conversation on the replacement provider, unless it has already used that provider in
  its working copy, in which case it picks that conversation back up. If a rename or
  deletion would change an agent that another device is driving, dux refuses the save and
  names that agent and device: set your edits aside, press **Take over** on the agent,
  restore the dialog, and save. While dux is in the middle of any change to an agent, a tab
  or a project (creating an agent, a pull request lookup for one included, starting,
  stopping, restarting or removing one, closing a tab, pulling, switching or renaming a
  branch, adding or deleting a project, or saving a project setting), a save that renames
  or deletes a provider is refused, noting that dux is in the middle of another change and
  nothing was lost: wait a moment and save again. A renamed provider keeps its section of
  `config.toml`, comments and keys you added by hand included, under its new name.
- **Applied at once:** saving writes `config.toml` and updates dux immediately. New agents
  and tabs pick up the change; running ones keep what they started with until their next
  start.

## Anatomy of a provider

Providers live under `[providers.<name>]` in `config.toml`. Every field but the one
only Codex has:

```toml
[providers.claude]
# The CLI command for this provider's sessions.
command = "claude"
# Arguments passed when launching an interactive PTY session.
args = []
# Optional args used when reconnecting a detached session. Leave empty for CLIs
# that don't support resuming a session scoped to the working directory.
resume_args = ["--continue"]
# Optional timeout (ms) for a resumed session that renders nothing. If a resume
# hangs before showing output, dux kills it and starts fresh. 0 disables it.
resume_wait_timeout_ms = 0
# Hint shown to the user when the command isn't found on PATH.
install_hint = "curl -fsSL https://claude.ai/install.sh | bash"
# Where the mouse wheel and the page scroll keys go over this provider,
# in the windowed agent pane and in fullscreen alike.
#   false = dux decides from what the program does: the wheel goes to the
#           program when it asked for the mouse, and the page keys when it
#           draws the full window; otherwise they scroll the history dux
#           keeps for it.
#   true  = always send the wheel and the page keys to the program.
forward_scroll = false
# What a dragged, dropped or pasted file's path looks like when the web UI
# writes it into this provider's prompt. Web only, which is what the "web_"
# prefix says: in the terminal UI, dropping a file on the window is your
# terminal emulator's job. One of "bare", "single_quoted", "double_quoted" or
# "backslash_escaped"; absent means "bare".
web_dragdrop_paste = "bare"
# Which CLI this command runs, for a wrapper script whose name is not the CLI's.
# dux knows claude, codex, opencode, copilot, grok and agy: for a command with
# one of those names it asks the command for its version, and builds the command
# line itself so each tab keeps its own conversation. It never runs a command with
# any other name to find out, so set this for a wrapper. A value dux does not know
# means the command runs as configured. Leave it absent to go by the name.
# cli = "claude"
# Whether each tab of a CLI dux knows keeps its own conversation and reopens it.
# false runs the CLI like any other command: a start that resumes adds
# resume_args, which continue the folder's last conversation. A CLI older than the
# first version dux tracks also runs that way. Absent means true.
track_conversations = true
# Whether dux shows each tab's status as its CLI reports it: working, needs you,
# failed or idle. false keeps only the status dux works out from the screen.
# Applies to a tab at its next start. Absent means true.
track_status = true
```

`cli` and `track_conversations` matter only for the six CLIs dux knows. dux recognises
those by the file name of `command` and asks the command for its version; it never runs a
command with any other name to find out, so a wrapper such as `work-claude` needs
`cli = "claude"`. A CLI older than the first version dux tracks runs as configured, and
its provider carries a note naming the version it needs. A `cli` value dux does not know that
is already in the file stays as it is until you change it. The web UI's providers dialog,
`dux providers show` and `dux config get` say dux does not know it, and `dux.log` records
that when dux starts; typing a new one, with `dux config set` included, is refused.
[Supported agents](/docs/supported-agents) lists those versions.

A known CLI whose `args` choose a conversation themselves, or whose `resume_args` are
neither the shipped ones nor the CLI's plain "continue", is your choice and runs as
configured; dux says which once, in the terminal UI's status line and in a browser notice.
For `resume_args` of your own it also writes `track_conversations = false` to the
provider's block once; to turn tracking back on, remove `resume_args` from the block and
set `track_conversations = true`. Antigravity also runs as configured while dux runs
without its control socket; see [Antigravity](/docs/supported-agents#antigravity).

`approval_hook` matters only for Codex. dux passes Codex a hook that reports the tab's
conversation at each message, and Codex asks you once to approve it. When you decline,
dux writes `approval_hook = false` to the provider's block, says so once, and follows the
conversation by Codex's window title alone. Set it back to `true` and Codex asks again.
Only a provider that runs Codex has it in its block:

```toml
# Codex only: whether dux passes Codex its hook, which reports the conversation
# at each message. Codex asks once to approve it. If you decline, dux writes
# false here and follows the conversation by the window title alone; set it to
# true to be asked again. Absent means true.
# approval_hook = true
```

`web_dragdrop_paste` takes `bare`, `single_quoted`, `double_quoted` or `backslash_escaped`.
An unrecognized value falls back to `bare` silently.

> [!TIP]
> What each value writes into the prompt, and which one your CLI wants, is covered in
> [Dropping and pasting files onto an agent](/docs/dropping-files). In short: if a dropped
> path arrives as plain text instead of attaching, try `single_quoted`; if it arrives
> mangled with stray quotes or backslashes, the CLI wants it `bare`.

## A CLI of your own and its status

A CLI of your own gets the same status as the six that come wired in if it speaks the
Program Status Protocol (`OSC 7501`), which a CLI uses to tell its terminal whether it is
working, waiting on you, finished or failed. Look the name up if you write one. dux
answers the CLI's question about it and shows what it reports; there is nothing to
configure. A CLI that does not speak it is judged by its screen, its bell and its
notifications. [Attention indicators](/docs/attention-indicators) has the states and
what makes each go away.

`track_status` is the one switch: `false` keeps only the screen's reading for that
provider, and a change applies to a tab at its next start. See
[where each CLI's status comes from](/docs/attention-indicators#where-each-clis-status-comes-from).

In the browser it is the **Status** choice in the Providers dialog.

![The Status choice in the Providers dialog, with As the CLI reports it and From the screen as the two options and the sentence under it saying what the selection does.](/screens/providers-dialog-status.png)

## What a custom command inherits

A command dux does not recognise gets the basics, the connection and desktop groups and
the names in `passthrough` from `[agent_environment]`, and none of the variables that
belong to one CLI. On an install that predates the table, `passthrough` is `["*"]` and
the command inherits everything until you shorten it. A variable you set in `[env]`
always reaches it. A wrapper whose `cli` names a known CLI inherits that CLI's own
variables too. See
[Which variables an agent inherits](/docs/configuration#which-variables-an-agent-inherits).

## A worked example

Say you have a CLI called `myagent` that you launch interactively with no extra
arguments and resume with `--continue`. The whole integration is this:

```toml
[providers.myagent]
command = "myagent"
args = []
resume_args = ["--continue"]
install_hint = "see https://example.com/install"
```

Save the config and apply it (run **Reload config** from the browser's cog menu or
`reload-config` in the terminal UI's palette, or restart dux), and `myagent` is a provider
you can use as a default or switch an agent or tab to. `forward_scroll` and
`web_dragdrop_paste` are left absent here, which means dux decides where scrolling goes
and pastes a bare path.

## Choosing a provider per project

A project can pin a default provider so new agents start with the right CLI:

```toml
[[projects]]
id   = "a4f3..."
path = "$HOME/projects/web-app"
name = "web-app"
default_provider = "myagent"
```

> [!NOTE]
> There is no provider picker in the create-agent prompt: a new agent uses its project's
> default provider.
>
> To move an existing agent to a different CLI, run the `change-agent-provider` palette
> command in the terminal UI, or pick **Change agent provider…** on the agent's `⋯` menu
> in the browser. It takes effect the next time that tab launches.

## When a provider is missing

If a project, agent, tab, or `[defaults].provider` names a provider that is not configured
(for example, because its `[providers.<name>]` block was removed from `config.toml` by
hand before dux started or while it was running), dux never tries to run a program named
after the missing provider.

Instead, whenever dux loads or reloads its config and whenever an agent or tab starts, it
falls back to the configured default provider for new agents (or to `claude` if the
default itself is not configured) and shows a warning naming both the missing provider
and the one used in its place.

## When a provider's command is not installed

A provider whose `command` dux cannot find on your machine is flagged before you launch
it, not after. The warning appears in three kinds of place.

- **Where you choose a provider.** In the browser: the dropdown next to the tab strip's
  **+**, **Change provider…**, the new-tab choice in an agent's menu, the standalone agent
  and change-provider dialogs, a project's default provider, the global default in
  Preferences, and the **Edit agent providers…** list. In the terminal UI: the pickers for
  a new tab, for changing an agent's provider, for the global default and for a project's
  default.
- **Where you confirm something that starts a provider.** When a new agent, a fork, an
  agent from a pull request or an agent from a worktree is about to start a provider whose
  command is missing, the step where you confirm it says which provider that is and warns
  about it; the terminal UI names the provider there even when nothing is missing. In the
  browser the same goes for **New agent tab** in an agent's **Add to this agent** dialog
  and for the **+** on the tab strip, whose tooltip carries it.
- **Where you start a stopped tab or agent.** The cards that offer to start one, in both
  surfaces.

A project's **Inherit global default** choice carries the warning of the global default,
since that is the provider a new agent there would start.

In the browser the warning is an exclamation icon next to the provider's name. Hover it,
tap it, or reach the row with the keyboard and the tooltip names the command and adds your
`install_hint` when the provider has one. The icon is never a stop of its own inside a
row, a menu item or a button, and pressing it never triggers the row's action. In the
**Edit agent providers…** list the same sentence also sits under the **Command** field of
the selected provider. In the terminal UI a picker row carries the command followed by
"not found", adds the install hint when the row has room for it, and the step that
confirms a new agent shows the same short note. The whole sentence appears on the cards
that offer to start a stopped tab or agent, including the screen of a stopped agent, and
in the status line when a tab is added with no picker because only one provider is
configured.

![The provider chooser beside an agent's new-tab button, with an exclamation icon beside a provider whose command is not installed and its tooltip naming the command and the install hint.](/screens/provider-not-installed.png)

It is a warning only. The provider stays selectable, and launching it fails the way it
always has, with the install hint. A provider whose command is found shows nothing extra.

dux looks for each command in the background, at startup, straight away when a
provider's `command` changes, and then on an interval you set:

```toml
[ui]
provider_probe_interval_secs = 30  # 0 looks only at startup, when a command changes, and when a provider starts after a look that could not run
```

So installing or removing a command is reflected within that many seconds, with no
restart.
