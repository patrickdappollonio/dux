---
title: Introduction
description: What dux is, the mental model behind it, and how the pieces fit together.
group: Getting started
order: 1
---

`dux` runs several AI coding agents in parallel, usually each in its own git worktree,
or in a folder you already have when you ask for that. It starts the real CLI for each
agent (Claude Code, Codex, Copilot, Grok, OpenCode, Antigravity, or anything else you can
run in a terminal) inside an embedded pseudo-terminal: there is no protocol layer, adapter or JSON-RPC in
between. You get the tools
you already use, side by side, each in its own branch.

## Two front ends, one workspace

dux has a terminal UI and a web UI. Both are first class, and both share the same
projects, agents, worktrees and config file, so an agent you start in one is the same
agent in the other.

The terminal UI:

![The dux terminal UI: six agents listed on the left with three of them working, the selected agent's live terminal in the middle, and its changed files on the right.](/screens/tui-two-front-ends.png#full)

The same workspace in the browser:

![The same six agents in the dux web UI, the same three working, the same agent selected, with its terminal in the middle and its changed files on the right.](/screens/web-two-front-ends.png#full)

They differ on purpose:

- The **terminal** gives you full keyboard control, rebindable keys, a command palette
  and themes.
- The **browser** gives you reach: any device on your network, a phone included, plus
  editing files in the page and desktop notifications.

To know whether something is available where you are, ask the surface. The terminal's
help overlay and command palette list what it can do; the browser's cog menu and row
menus list what it can do.

The web UI is [server mode](/docs/server-mode). You start it with `dux server`, turn it
on from a running terminal UI, or let a terminal UI serve it in the background. Either
way there is one dux, so moving between the front ends never starts a second copy of
anything, and your agents keep running.

## The mental model

dux has three nouns:

- **Projects** are git repositories you have added to dux. A project points at a
  checkout on disk and remembers your preferences for it.
- **Agents** are sessions running inside a project. Each one gets its own git worktree
  on its own branch, so two agents on the same repo never step on each other. You can also
  start one right in a git worktree you made yourself, which dux then never removes. A
  **standalone agent** is the other exception you ask for by name: it runs in a plain folder,
  one dux creates for it or one you already have, with no branch and no worktree of
  dux's. dux never moves or removes a folder you chose. See
  [Creating agents](/docs/creating-agents).
- **Providers** are the CLIs that power agents. Claude, Codex, OpenCode, Copilot, Grok, and
  Antigravity ship configured out of the box, and you can wire up any other command yourself.

You add a project, then spin up an agent. It starts on the project's default provider;
dux creates the worktree, launches the CLI in a real terminal, and tracks the session so you
can walk away and reconnect later.

## The three panes

Both front ends lay the workspace out the same way:

- The **left pane** lists your agents in a single flat list, most-active first unless you
  pick another order, with a search filter and a project chooser. Your project and standalone terminals are rows of
  the same list, sorted with the agents.
- The **center pane** shows the focused agent's live terminal, and it is a real typing
  surface on both front ends: focus it and your keystrokes go to the agent, while dux's
  own shortcuts keep working around them.
  - The terminal UI adds a fullscreen toggle that passes input straight through, and its
    center pane doubles as the diff view.
  - An agent's companion terminals dock under it in the same pane, on both front ends,
    and the pane shows the agent alone, the agent and its terminals split, or the
    terminals alone. In the split the part you are not typing in is drawn grey and faded.
    In the terminal UI a layout key cycles the three and the focus keys visit the dock as
    a pane of its own; in the browser on a computer the dock strip carries the layout
    buttons, and on a phone you switch between the agent and its terminals, one at a time.
  - In the browser a diff opens in the file editor instead: an overlay on a computer, a
    page of its own on a phone, where Back returns you to the changed files.
- The **right pane** shows the files an agent has changed, with diffs.

This is the terminal UI, with a prompt being typed straight into the center pane while the
agent streams its work and the sidebar marks the agent as typing.

![The terminal UI: the agent list on the left, a running agent's terminal in the middle with a prompt being typed into it, and the changed files on the right.](/screens/tui-typing-in-pane.png)

> [!IMPORTANT]
> In the terminal UI's windowed layout, not every key reaches the agent. dux keeps its
> own chords for itself: pane navigation, the command palette, tab switching, and the
> rest of its bindings fire in dux instead of typing into the agent. Fullscreen sends
> everything straight to the agent, so it is the escape hatch when the agent needs a key
> dux normally keeps.

> [!TIP]
> Three ways to get a key to the agent while windowed:
>
> - **Free the chord.** Every dux binding is configurable under `[keys]`; see
>   [Configuration](/docs/configuration#keybindings).
> - **Send Tab to the agent.** Tab has its own switch, `[ui] tab_reaches_agent`, because it
>   moves between panes rather than typing. Turn it on and Tab and Shift-Tab go to the
>   agent, and the pane-focus bindings move between panes instead. The help overlay
>   names their keys; `[keys]` changes them.
> - **See what dux receives.** The `input-debugging` palette command shows exactly what
>   dux gets for each keypress: the key it reads and the bytes your terminal sent for it.
>   Two chords that show the same key and the same bytes are two dux cannot tell apart,
>   and a key dux cannot read at all says so. Keep it open while you work out a binding.

In the terminal UI, focus-next and focus-previous keys move between panes, and every
pane has its own local key combinations; the in-app help overlay is the authoritative
list. In the browser the same three panes are click-driven, with a collapsible sidebar
and a resizable Changes split; see
[The workspace in the browser](/docs/web-workspace).

### When an agent deletes its own working copy

An agent works inside a git worktree, and it can remove that worktree from inside it:
merging its branch and then deleting the branch takes the directory with it. dux cannot
stop that, so it says so instead. The changed-files pane goes quiet with a sentence naming
the directory that is gone, and the agent's row says **working copy missing** where it
would normally name the project.

> [!IMPORTANT]
> The agent's process, if it was still running, keeps running in a directory that no longer
> exists.
>
> The `recreate-working-copy` command checks the agent's branch out again at the same path,
> which is what lets an agent whose CLI keeps its history per directory resume the same
> conversation. The browser has the same action in the agent's menu. The code changes that
> were in the old directory are gone: this puts the directory back, not its contents.
> It works for an agent in a working copy dux made for a project, as long as dux has not
> found a folder at that path since that it cannot confirm is the one it made; then dux
> offers no recreate, and the agent's info says why. For an agent in a
> worktree you made, bring the worktree back with git; for a standalone agent, restore its
> folder yourself. Or delete the agent.

### Recreating it while the agent is running

You can run `recreate-working-copy` under a running agent. What happens to each running tab
depends on its CLI:

- **Claude and Grok** never notice the folder going and carry on in the recreated one with
  their conversation intact (Grok is assumed to behave like Claude, not measured separately).
- **Any other CLI that can pick its conversation back up** cannot follow the folder: one
  whose conversations dux tracks, or one with a continue flag in its `resume_args`. The
  confirmation offers to restart those tabs, *ticked by default*: once the working copy is
  back, dux shuts them down politely and starts each again so it continues its
  conversation there. A tab whose conversations dux tracks reopens its own conversation.
- **A second tab of the same CLI**, when dux does not track that CLI's conversations,
  starts fresh, because only one tab per CLI gets its conversation back through the
  continue flag. The message afterwards says so.
- **A CLI with no way to pick a conversation back up** is left running, because
  restarting it would lose the conversation. Stop and start it yourself if it cannot
  follow the folder.

### Which branch comes back

The confirmation spells out all three cases, and the message afterwards names the one that
actually happened:

- **The branch still exists locally.** It is checked out again and its commits are exactly
  where the agent left them.
- **It is gone locally but still on the remote.** dux creates it again from
  `origin/<branch>`, holding everything that had been pushed.
- **It is gone everywhere.** dux creates it again from the project's source branch, and the
  commits that branch held are *not* coming back.

### Very large diffs in the terminal UI

The terminal UI draws its diffs itself, and a large enough file makes that slow. There are
two ceilings, both measured on the two versions together: the last committed one and the
one on disk.

- Over **1 MiB, or 20,000 lines**, the diff is still drawn, without syntax highlighting.
  Added and removed lines keep their green and red; only the token colors inside them go.
- Over **16 MiB, or 200,000 lines**, dux does not diff the file itself. It asks git for the
  diff instead and shows the first **4,000 lines** of it (or the first 2 MiB, whichever
  comes first), with the added and removed colors and no syntax highlighting. When there is
  more than it shows, a line above it says how many lines the whole diff has. If git cannot
  diff the file either, you get a message saying so.

A binary file is unaffected: past every ceiling it keeps the same summary it always had,
since there is no text diff to cut.

> [!IMPORTANT]
> Past that ceiling, what you see is the start of the change, not all of it. Open the file
> in your editor, or run git diff yourself and narrow the comparison to the part you care
> about.

The browser's diffs are the editor's, and they have a limit of their own; see
[Git without leaving the browser](/docs/web-git).

## Where dux keeps its files

dux stores everything in one directory:

- **Linux:** `~/.config/dux/`
- **macOS:** `~/.dux/`

Inside are `config.toml` (your settings), `sessions.sqlite3` (session state), `dux.log`
(the first place to look when something misbehaves), a `themes/` directory for themes
you write, and `worktrees/`, which holds the checkouts your agents work in.

> [!NOTE]
> That directory is **yours alone**. dux makes it owner-only on every startup, and sets
> owner-only permissions on the files it manages. Your config and session database can
> hold environment variables you set for a project, which is exactly where an API token
> tends to live, so no other user on the machine gets to read them.
>
> If you are upgrading from a world-readable directory, the next start tightens it. That
> pass only ever removes group and world access, never your own.

> [!WARNING]
> Making `config.toml` read-only does **not** stop dux saving over it. A save writes a
> new file and renames it into place, which needs write permission on the directory
> rather than on the file, so a read-only config is replaced anyway and comes back
> owner-writable. If you need a config dux cannot touch, keep it somewhere dux does not
> write to.

A `config.toml` that is a symlink (into a dotfiles repository, say) **stays a symlink**:

- Saves write through it to the file it points at, owner-only like any save.
- If that file is missing, dux will not start, and a reload keeps the running settings,
  password included. dux never creates the file or replaces the link.
- The startup pass that tightens modes never follows a symlink, so it leaves the linked
  file's mode alone.
- A mode dux cannot set is a warning, not an error, so a directory on a volume without
  `chmod` still works and dux still starts.

### What dux remembers, and for how long

dux keeps a record of every agent it creates and every worktree it makes, removes or
starts an agent in. A record stays for good: deleting the agent or removing the worktree
closes it and keeps it. An agent's record holds every name the agent had, its project, the
providers it ran, its folder, its branches, the pull requests attached to it, its tabs and
the ids of the conversations they held, and when it was created and deleted.

Nothing in dux lists deleted agents or shows these records. dux reads them to tell which
worktrees it made, which decides what it offers to start an agent in and what it removes
(see [a worktree dux made](/docs/creating-agents#a-worktree-dux-made)).

The records live in `sessions.sqlite3` with the rest of your session state:

- `dux config reset` keeps the database, and the records with it.
- `dux config reset --all` deletes the database, and the records go with it (see
  [factory reset in detail](/docs/configuration#factory-reset-in-detail)).
- Copying or restoring `sessions.sqlite3` carries the records with it. Do it while dux is
  stopped: while dux runs, its latest writes are in the database's `-wal` and `-shm` files
  beside it. A copy restored from a backup knows only the worktrees dux had made when the
  copy was taken. A worktree dux made since, inside its `worktrees/` directory, is one dux
  cannot tell who made: dux starts no agent in it, and the worktree manager lists it apart
  from dux's own and keeps its branch if you remove it (see
  [a worktree dux cannot tell who made](/docs/creating-agents#a-worktree-dux-cannot-tell-who-made)).
- A worktree that a dux older than these records made and kept after you deleted its agent
  has no record either, and counts the same way. An agent that a dux older than these
  records created and deleted has no record.

## Where to go next

- [Server mode overview](/docs/server-mode): the web UI, how to start it, and who can
  get in, with or without the optional password, before you expose it.
- [The workspace in the browser](/docs/web-workspace): the browser layout, its
  terminals, and the phone experience.
- [Reaching dux over Tailscale](/docs/tailscale): open your workspace on your phone,
  and the caveats that come with it.
- [Configuration](/docs/configuration): the config file, where it lives, and how it
  expands environment variables.
- [First run & what's new](/docs/first-run-and-whats-new): the welcome screen, the
  what's-new screen, and how to turn either automatic screen off.
- [Managing themes](/docs/themes): switch the look, or build your own.
- [Custom CLI agents](/docs/custom-agents): teach dux to drive any CLI you like.
