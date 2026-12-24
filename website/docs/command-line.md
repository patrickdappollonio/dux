---
title: The command line
description: List and change projects, agents, tabs, terminals, macros and the rest from a shell, on this machine or a dux somewhere else, with output a script can read and exit codes it can trust.
group: Guides
order: 55
---

dux is a terminal UI, a web UI, and a command line. Everything you can see in the sidebar
you can list from a shell, and the command line also covers:

- creating and removing projects, agents and tabs, renaming agents, and changing their
  settings;
- switching a project's base branch and changing its environment variables;
- removing a worktree no agent has, or a folder a removal left behind;
- starting and stopping agents and tabs, forced or not;
- placing the sidebar's rows and an agent's tabs in the order you want;
- repairing an agent by recreating its missing working copy or running its startup command
  again, and reading that command's logs;
- an agent's pull requests;
- asking the running dux to reload its config;
- the resources kept in `config.toml`, each with its own commands: macros, providers, keys,
  themes and the environment.

For example:

```bash
dux projects ls
dux agents add --project web --name fix-login
dux agents tabs add fix-login --provider codex
dux agents rm fix-login --delete-worktree
dux macros add Review "review this diff for bugs" --surface agent
```

The commands are nouns with verbs under them, the way `docker` does it: `ls` (also
`list`), `show`, `add`, `rm` (also `remove`), and `start` and `stop` where they make
sense. `--help` works at every level, from `dux --help` down to `dux agents tabs rm --help`,
and the [command line reference](/docs/cli-reference) lists every flag of every command
with that same text.

## It talks to a running dux

Projects, agents, tabs, worktrees, terminals and connections live in the dux that is
running, so the command line asks that dux rather than reading anything behind its back.
`dux reload` asks that dux to read its `config.toml` again, so it needs one running too.
Any dux will do: the terminal UI, the web server you flipped to, the terminal UI serving
in the background, or `dux server`. Nothing needs turning on.

With no dux running, those commands stop and say so:

```text
This machine's dux isn't running. Start it with dux or dux server, then try again.
```

A dux that is running but cannot be reached says that instead, with its PID, and why
when dux knows. The usual fix is to restart it. A dux that has only just started gets up
to two seconds to open its socket; if it still has not, the command says dux is still
starting, and trying again in a moment is the fix.

The resources that live in `config.toml` (macros, providers, keys, themes and the global
environment) do not need dux running; [see below](#resources-kept-in-configtoml).

## Commands

| Command | What it does |
|---|---|
| [`dux projects ls`](/docs/cli-reference#dux-projects-ls), `show <project>` | Projects, with their branch and how many agents each has. `show` prints the default provider or that it inherits the global one, the auto-reopen setting, and the startup command. |
| [`dux projects set <project>`](/docs/cli-reference#dux-projects-set) | Changes the project's default provider (`--provider`, or `--inherit-provider`), whether its agents may reopen when dux starts (`--auto-reopen` or `--no-auto-reopen`), and the startup command (`--startup-command`, or `--no-startup-command`). When a multi-field change saves some settings and not others, it says exactly which and exits non-zero. |
| [`dux projects add <path>`](/docs/cli-reference#dux-projects-add) | Adds a project. `--name` names it, `--checkout-default` checks the repository's default branch out first, and `--init` makes a plain folder a git repository with a first commit. |
| [`dux projects rm <project>`](/docs/cli-reference#dux-projects-rm) | Removes a project and its agents from dux. Their worktrees stay on disk unless you add `--delete-worktrees`, and a worktree you made yourself stays even then. With that flag the lines before the confirmation tell what the **Delete project…** dialog tells: they name the worktrees it deletes and the ones that stay, with why, say for each worktree it deletes how many of its files are not committed and will be deleted with it whenever that is any at all (or that dux could not look), and say for each agent whose branch goes with its worktree how many commits are on no branch that stays and no remote, or that dux could not count them and why, or, from a dux that does not report the commits, that the count is not available from it whenever it deletes a worktree. With `--yes` it prints those lines and goes on. |
| [`dux projects set-base <project> <branch>`](/docs/cli-reference#dux-projects-set-base) | Switches the project's folder to that branch and makes it the branch new agents start from, as **Change base branch…** does. The branch can be local or one only `origin` has. It asks first, naming the project, its folder and the branch, and prints how the checkout ended: git refuses a switch that would lose uncommitted changes in the folder, and a branch an agent has checked out cannot be the base. Both exit 1 with dux's own sentence. |
| [`dux projects startup logs <project>`](/docs/cli-reference#dux-projects-startup-logs) | Prints the newest log of the project's startup command, from any of its agents' worktrees. `--list` prints every log's name and time, newest first, and `--name <log>` prints that one. |
| [`dux projects worktrees ls <project>`](/docs/cli-reference#dux-projects-worktrees-ls) | Every worktree the project's worktree manager lists: the ones dux made, the ones you made, and the ones dux cannot tell who made. The `MADE BY` column tells them apart and, for one dux cannot tell who made, says why. `NEW AGENT` says whether an agent can be started in it, the next columns which agent holds it and whether it is dirty, in use, or being removed, and `NOTE` why the project does not remove one dux made, or that a worktree's folder is gone. |
| [`dux projects worktrees rm <project> <worktree>`](/docs/cli-reference#dux-projects-worktrees-rm) | Removes one worktree no agent has, with everything in its folder, as the worktree manager does. Name it by its folder's whole path, the folder's name, or its branch. It asks first, naming the project, the folder and the branch, and says when the folder holds uncommitted changes. `--delete-branch` deletes the branch too and `--keep-branch` keeps it; with neither, the branch is kept, because the worktree manager cannot tell who made the branch of a worktree no agent has, and the question says `--delete-branch` deletes it too. The output says what became of the branch. When git refuses to delete it (another worktree has it checked out), the worktree is gone, the branch is not, and the command says so and exits 1. A worktree an agent is using or something is still running in is refused with dux's own sentence and exit 3: delete the agent or wait for it to finish. A worktree you made is refused before anything is asked, with exit 2, since dux never removes one, and so is one dux cannot tell who made that the worktree manager does not offer to remove, and one dux made that this project does not remove, for another project or outside its worktrees directory. When git could not empty the folder, the removal ends unfinished, the command prints dux's sentence and exits 1, and the folder is then listed by `dux projects leftovers ls`. |
| [`dux projects leftovers ls <project>`](/docs/cli-reference#dux-projects-leftovers-ls), `rm <project> <folder>` | The folders a worktree removal left behind, with the branches each keeps that dux can delete, who made each one (dux, or the branch existed before its agent, or no record), and the ones it keeps and why. `rm` deletes one folder, with everything in it, and the kept branches you name with `--delete-branch <name>` (repeat it for each) or, with `--delete-branches`, every deletable one dux created; none by default. A branch dux did not create, or whose origin it has no record of, is deleted only when you name it. It asks first, naming the folder, every branch it deletes and every branch it keeps, and says of each branch dux did not create, or whose origin it does not know, which it is. When something is using the folder or a deletion is already running, the command prints dux's sentence and exits 3. When the folder is already gone and everything asked for is done, the command clears the record, prints dux's sentence and exits 0. When dux declines because the folder is not one it may remove, or only part of it was deleted, the command prints dux's sentence and exits 1. |
| [`dux projects env ls <project>`](/docs/cli-reference#dux-projects-env-ls), `set <project> <name>`, `rm <project> <name>` | The project's environment variables, which its agents and terminals get on top of the global ones. `ls` prints only the names, and `--show` the values too. `set` and `rm` change one variable and leave the others as they are, so variables set one after the other, here or in the browser or the terminal UI, all land: their environment editors save only the variables edited in them, so a variable set here while one was open is kept, unless that editor changed the same variable. A change that arrives while an earlier change to the same project is still being saved, from here or anywhere else, is refused, exits 3 and saves nothing; run it again once that change has ended. A value ending in spaces or tabs is kept as set here unless its line is edited in one of those editors, which drop a line's trailing spaces and tabs. `rm` asks first, naming the project and the variable, and removes any variable the project sets, even one whose name no agent could start with. `set` refuses a name or value no agent could start with before anything is saved, without repeating the value, and also a value with a line break, since those editors hold one variable per line. Agents and terminals already running keep what they started with. |
| [`dux projects move <project> <to>`](/docs/cli-reference#dux-projects-move) | Places a project among projects: `top`, `bottom`, `up`, `down`, or a position counted from 1. |
| [`dux agents ls`](/docs/cli-reference#dux-agents-ls), `show <agent>` | Agents and their state. `--project` keeps one project's; `--worktrees` prints just each agent's id and folder. `show` prints the agent's provider, whether it reopens when dux starts, and the names of the variables dux held back from each running tab's CLI (see [Which variables an agent inherits](/docs/configuration#which-variables-an-agent-inherits)). An agent in a worktree you made shows its workspace as `external worktree`, and `show` adds that dux never deletes that worktree or its branch. |
| [`dux agents rename <agent> <name>`](/docs/cli-reference#dux-agents-rename) | Renames an agent. `--rename-branch` renames its git branch too, and the question warns when the branch has a pushed copy or an open pull request that keeps the old name. |
| [`dux agents set <agent>`](/docs/cli-reference#dux-agents-set) | Changes the agent's provider (`--provider`) or whether it may reopen when dux starts (`--auto-reopen` or `--no-auto-reopen`). A provider change takes effect when the agent next starts; a running agent keeps its current provider. |
| [`dux agents add`](/docs/cli-reference#dux-agents-add) | Creates an agent: in a project, from a pull request, as a fork, or in a folder of your own. See [Creating an agent](#creating-an-agent). |
| [`dux agents rm <agent>`](/docs/cli-reference#dux-agents-rm) | Deletes an agent. `--delete-worktree` removes its worktree too, and the line before the confirmation says how many of the worktree's files are not committed and will be deleted with it, as the delete dialogs do, whenever that is any at all (or that dux could not look). `--delete-branch` or `--keep-branch` decides the branch the worktree is on, and `--delete-other-branches` or `--keep-other-branches` decides every other branch it has been on, like the delete dialogs' two boxes. With a branch flag and `--delete-worktree`, the command reads the agent's branches first: the confirmation names each branch it will delete, the line before it says how many commits deleting them loses when that is any at all, and each is deleted only at the commit it pointed at when the command read it. The project's own branch is never deleted, and the confirmation says so. When a branch flag names only one of the two, keep or delete, the other is decided as the dialogs' box starts, ticked or not, and the confirmation names what that deletes and what it keeps, so `--keep-other-branches` alone still deletes the branch dux created for the agent when the dialog would. When dux could not read the branch the worktree is on, the confirmation says that branch is kept, and `--delete-branch` is refused before anything is asked, with nothing deleted. When git could not count the unpushed commits a branch would lose, that branch is kept and the line before the confirmation says why, as the dialogs do; a flag asking to delete it is refused before anything is asked. With no branch flag at all, the command reads no branches and counts no commits, so none of that applies: the confirmation names no branch, and dux decides by who made each one, so only the branch dux created for the agent goes, and only while dux can prove it is still that branch. Without `--delete-worktree` every branch is kept. The branch delete flags need `--delete-worktree`, because git will not delete a branch a worktree still has checked out. For an agent in a worktree you made, `--delete-worktree` and every flag that deletes a branch are refused before anything is asked: the worktree and its branch stay. For a standalone agent, `--delete-folder` deletes its folder too, with everything in it; only a folder dux created can be, since a request to remove a folder you chose is refused. `--keep-folder` keeps the folder even when dux created it. With neither, a folder dux created goes and a folder you chose stays. A folder dux created stays while another agent still uses it, `--delete-folder` or not, and the confirmation names that agent. |
| [`dux agents stop <agent>`](/docs/cli-reference#dux-agents-stop), `start <agent>` | Stops everything an agent runs, or starts it again. A stop asks its programs to shut down and waits the configured grace for them; `--force` ends them at once, cutting off whatever they were doing, and the question says so. A start picks the conversation back up when the provider can; `start --force` ends a running provider and starts it fresh, without its conversation, and the question says that too. |
| [`dux agents recreate <agent>`](/docs/cli-reference#dux-agents-recreate) | Checks the agent's branch out again at the path of its working copy when that folder is gone, as **Recreate working copy…** does. It has dux look at the folder first, so it works right after the folder was deleted even with nothing showing the agent, and it is refused while the folder is there, for an agent in a worktree you made, which dux never recreates, once dux has found a folder it did not make at that path, and while git still registers a worktree there on a branch dux did not create for the agent. It asks first, naming the agent, the folder and the branch, and prints how the checkout ended. `--restart-tabs` also stops the running tabs whose program cannot follow the recreated folder and starts them again once it is back; the question names them. When the copy is back but a restarted tab could not start, the command says both, names the tab, and exits 1 as a change that partly failed does. |
| [`dux agents startup rerun <agent>`](/docs/cli-reference#dux-agents-startup-rerun) | Runs the project's startup command again in the agent's worktree, one you made yourself included, where the command did not run when the agent started. It asks first, naming the agent, its worktree and the project, and prints how the run ended; a run that failed exits 1. |
| [`dux agents startup logs <agent>`](/docs/cli-reference#dux-agents-startup-logs) | Prints the newest log of the startup command in the agent's worktree. `--list` prints every log's name and time, newest first, and `--name <log>` prints that one. There is no follow mode: run it again once the command has ended. A standalone agent has no startup command, so it has no logs, and the command says so. |
| [`dux agents move <agent> <to>`](/docs/cli-reference#dux-agents-move) | Places an agent in the sidebar, among the agents and terminal rows it shows: `top`, `bottom`, `up`, `down`, or a position counted from 1. `top` and `bottom` go as far as the sidebar can show the agent, so a running agent stays above the ones that are not; `up` and `down` move it one place the sidebar can show, past the next row you see; and a position it cannot show the agent at is refused, naming the ones it can. A real move switches the sidebar's sort to your own manual order; a move that changes nothing says so, succeeds and leaves the setting alone. |
| [`dux agents sort <mode>`](/docs/cli-reference#dux-agents-sort) | Chooses how the sidebar sorts: `active`, `updated`, `created`, `name` (A to Z), `name_desc` (Z to A), or `manual`. |
| [`dux agents tabs ls <agent>`](/docs/cli-reference#dux-agents-tabs-ls) | The agent's provider tabs and the state of each: `needs you`, `failed`, `working`, `running` (alive and not working), `stopped`, or `closing` for a tab you closed whose program has not exited yet. See [Attention indicators](/docs/attention-indicators). `dux agents show` lists the agent's closing tabs and terminals too, marked `closing`. |
| [`dux agents tabs add <agent>`](/docs/cli-reference#dux-agents-tabs-add) | Adds a tab, running the project's provider unless `--provider` names another. |
| [`dux agents tabs rm`](/docs/cli-reference#dux-agents-tabs-rm), `start`, `stop` `<agent> <tab>` | Closes, starts or stops one tab. Stopping keeps the tab, closing removes it. A close waits until the tab's program has exited, or until dux force-stops it at the end of the wait (see [A tab or terminal that is slow to close](/docs/agent-tabs#a-tab-or-terminal-that-is-slow-to-close)); with `--no-wait` the tab lists as `closing` meanwhile, and `rm` on a closing tab asks to force-stop it and does so at once. |
| [`dux agents tabs set <agent> <tab> --provider <name>`](/docs/cli-reference#dux-agents-tabs-set) | Changes the provider one tab runs. The running tab keeps its current provider until its next start. |
| [`dux agents tabs make-first <agent> <tab>`](/docs/cli-reference#dux-agents-tabs-make-first) | Makes a tab the agent's first: the one that starts and resumes the agent, whose provider becomes the agent's. Nothing restarts. |
| [`dux agents tabs move <agent> <tab> <to>`](/docs/cli-reference#dux-agents-tabs-move) | Places a tab among the agent's tabs: `top`, `bottom`, `up`, `down`, or a position counted from 1. The tab that starts and resumes the agent keeps that role wherever it now sits; the command says so when the tab you moved is that one. |
| [`dux agents prs ls <agent>`](/docs/cli-reference#dux-agents-prs-ls) | The agent's pull requests in its order, the one its banner shows first, then the hidden ones, each with its link. See [Pull requests](#pull-requests). |
| [`dux agents prs attach <agent> <ref>`](/docs/cli-reference#dux-agents-prs-attach) | Attaches a pull request from any repository, beside the ones the agent has. |
| [`dux agents prs detach`](/docs/cli-reference#dux-agents-prs-detach), [`hide`](/docs/cli-reference#dux-agents-prs-hide), [`unhide`](/docs/cli-reference#dux-agents-prs-unhide) `<agent> <ref>` | Detaches one you attached, hides one dux found, or shows a hidden one again in the place it had. |
| [`dux agents prs sort <agent> auto\|manual`](/docs/cli-reference#dux-agents-prs-sort) | Orders the pull requests automatically (open, draft, merged, closed, newest first) or in your own order. |
| [`dux agents prs move <agent> <ref> <to>`](/docs/cli-reference#dux-agents-prs-move) | Moves one to the `top`, `up`, `down`, or to a position counted from 1. |
| [`dux agents prs branches <agent>`](/docs/cli-reference#dux-agents-prs-branches) | Every branch the agent's worktree has been on, the current one first and the rest newest first, with its former names and its pull requests, then the pull requests on none of them: the ones you attached, and any dux found on a branch not listed. |
| [`dux terminals ls`](/docs/cli-reference#dux-terminals-ls) | Every terminal, who owns it, whether it is `open` or `closing`, and for a project or standalone terminal the row it is a tab of. |
| [`dux terminals add`](/docs/cli-reference#dux-terminals-add) | Opens a terminal: in an agent's worktree with `--agent`, at a project's root with `--project`, or a standalone one in your home folder with neither. Each of the last two is a new row of the agents list; `--row <row>` opens one as another tab of a row that is already there instead. |
| [`dux terminals rm <terminal>`](/docs/cli-reference#dux-terminals-rm) | Closes a terminal. With `--row`, closes the whole row it is a tab of, every tab of it. A close waits until the shell has exited or dux force-stops it at the end of the wait; `rm` on a terminal that is closing asks to force-stop it and does so at once, and `--row` force-stops the row's closing tabs and closes the others, naming each kind in its question. |
| [`dux terminals move <terminal> <to>`](/docs/cli-reference#dux-terminals-move) | Places a project or standalone terminal row in the sidebar, among the agents and the other terminal rows: `top`, `bottom`, `up`, `down`, or a position counted from 1, which go and are refused as for `dux agents move`. An agent's own terminal has no row of its own: it docks under the agent, so the command says so and tells you to move the agent instead. |
| [`dux macros ls`](/docs/cli-reference#dux-macros-ls), `show`, `add`, `rm` | Macros. `add <name> <text>` takes `--surface agent`, `terminal` or `both` (`agent` by default) and replaces a macro of the same name. |
| [`dux providers ls`](/docs/cli-reference#dux-providers-ls), `show <name>` | Providers, built-in and your own. `show` says when a provider's `cli` value names a CLI dux does not know, which then runs as any other command. |
| [`dux providers add <name> --command <program>`](/docs/cli-reference#dux-providers-add) | Adds a provider. Its other settings are flags: `--arg` (once per argument), `--resume-arg`, `--resume-wait-timeout <ms>`, `--install-hint`, `--forward-scroll auto` or `always`, `--file-drop-paste`, `--cli` (the CLI a wrapper runs, or `auto`), `--track-conversations yes` or `no`, `--track-status yes` or `no`, and, for Codex, `--approval-hook yes` or `no`. |
| [`dux providers edit <name>`](/docs/cli-reference#dux-providers-edit) | Changes the settings named, built-in providers included, and leaves the rest as they are. `--arg` and `--resume-arg` replace the whole list; `--no-args`, `--no-resume-args` and `--no-install-hint` clear one. `--restore-shipped` puts a built-in provider back to the values dux ships. With no setting named it is a usage error. |
| [`dux providers rename <name> <new-name>`](/docs/cli-reference#dux-providers-rename) | Renames a provider of your own. The default for new agents follows it to the new name. With dux running, so does every project, agent and tab that uses it; with dux stopped, only the projects in `config.toml` do, and agents and tabs keep the old name until a running dux changes them. |
| [`dux providers rm <name>`](/docs/cli-reference#dux-providers-rm) | Removes a provider of your own. With dux running, every project, agent and tab that uses it moves to the default provider for new agents, and a running one keeps it until it restarts; with dux stopped, only the projects in `config.toml` move, and agents and tabs keep the removed name until a running dux changes them. Removing the default itself needs `--default <provider>`, the one that takes its place. |
| [`dux providers set-default <name>`](/docs/cli-reference#dux-providers-set-default) | Makes a provider the default for new agents. |
| [`dux keys ls`](/docs/cli-reference#dux-keys-ls) | The terminal UI's keybindings. |
| [`dux themes ls`](/docs/cli-reference#dux-themes-ls) | The themes dux can load, and which one is in use. |
| [`dux env ls`](/docs/cli-reference#dux-env-ls), `set <name>`, `rm <name>` | The global environment. |
| [`dux server logs`](/docs/cli-reference#dux-server-logs), `dux server connections ls` | The server's log (`-f` follows it, `--lines <N>` picks how many lines to start from) and who is connected; see [Server mode](/docs/server-mode#the-servers-own-log). |
| [`dux remote …`](/docs/cli-reference#dux-remote) | Other machines' duxes; see [below](#another-machines-dux). |
| [`dux reload`](/docs/cli-reference#dux-reload) | Asks the running dux to read its `config.toml` again, as **Reload config** does, and prints how it took the file. It exits 0 when the settings are in force, printing dux's own sentence; 1 when dux applied them only partly or kept its current ones; 3 when another change is in the way, so dux refused the reload or, when its turn came behind a reload already running, could not start it; 4 when no dux answers; and 6 when the wait ran out before dux said how the reload went. It changes no setting, so unlike `dux config` it goes to the dux `--remote`, `DUX_REMOTE` or the default remote names. |
| [`dux operations show <id>`](/docs/cli-reference#dux-operations-show) | Where a change started earlier stands. |

A project, agent, tab or terminal is named by its id or by its name; a macro is named by
its name. A name that two of them share is refused with both ids, so you can pick one. A
new project, agent, tab or terminal's id is the last line `add` prints, so a script can
capture it:

```bash
agent=$(dux agents add --project web --name fix-login --yes | tail -n 1)
```

Paths you give are made absolute for the dux on this machine. A remote dux is another
machine, so it refuses a relative path; give the whole thing.

### Not a git client

The Changes pane is a convenience over git, which does the staging, committing, pushing,
pulling and discarding. The command line has no command for any of it (there is
no `dux agents commit` or `dux agents push`), because from a shell you already have git. A
script runs git in the agent's folder itself:
`dux agents show <agent>` prints that folder as `worktree_path`, or as `folder` for a
standalone agent, whose folder need not be a git repository at all.

```bash
git -C "$(dux agents show fix-login | sed -n 's/^worktree_path: //p')" status
```

### Pull requests

`dux agents prs` names one of an agent's pull requests by its link (copied straight from
the browser is fine, `/files` or a comment's `#issuecomment-…` included), as
`owner/repo#123` (the repository in any case), or as just `123`. `#123` works too, but
quote it (`'#123'`): your shell reads a word starting with `#` as a comment and drops the
rest of the line. A number two of its pull requests share, say `77` in two repositories,
is refused with both links, so you can name one as `owner/repo#77` or by its link. The
links are what `dux agents prs ls -q` prints, so its output feeds the other commands.
`attach` takes the same forms, and for a project agent a bare number means the agent's own
repository; for a standalone agent a bare number is refused, so name the pull request by its
link or as `owner/repo#123`.

- `detach` is for pull requests you attached and `hide` for the ones dux found; asking for
  the other one is refused before anything is asked, naming the command that does it.
- `move` takes `top`, `up`, `down` or a position counted from 1, and moves only a pull
  request the agent shows: one you hid, or a position past the ones it shows, is refused
  before anything is asked. One dux hid because it is finished is not refused up front:
  the move is asked about like any other, then dux refuses it, saying it is hidden because
  it is finished, and the command exits 1. So does `unhide` of one hidden that way.
- A move while the order is automatic switches to your own order, starting from the order
  you were looking at, and replaces any order you had saved; `sort <agent> manual` without
  a move brings a saved order back.
- A standalone agent has no branch of its own, so `dux agents prs branches` refuses it
  before anything is asked. Every other `dux agents prs` command works on pull requests you
  attach to it by hand.
- There is no command that opens a pull request: the command line may be talking to a dux
  on another machine, so it prints the links instead.

### Creating an agent

`dux agents add` needs to know where the agent comes from. `--name` names it, and
`--copy-uncommitted` brings the project's uncommitted changes along (with `--project`,
alone or with `--existing-branch`).

- `--project <project>` creates it on a new branch of that project.
- `--project <project> --existing-branch` uses a branch that already exists.
- `--project <project> --from-pr <number or URL>` creates it from a pull request.
- `--project <project> --from-worktree <path>` starts it in a worktree the project already
  has: one dux made is taken over, and one of your own is used in place, as
  [creating an agent from an existing worktree](/docs/creating-agents#creating-an-agent-from-an-existing-worktree)
  describes.
- `--fork <agent>` forks another agent into a new worktree from its branch.
- `--standalone <folder>` runs it in a folder of your own with no project, with an optional
  `--provider`.
- `--new-folder` creates a standalone agent in a new folder dux creates for it, named
  after `--name`, with an optional `--provider`.

#### A pull request with no project named

Give `--from-pr` an address or `owner/repo#123` and leave out `--project`, and dux finds
the project that has the repository. When none does:

1. It clones the repository (or adds an existing checkout of it) into the folder
   `--path <folder>` names or, by default, the server's project start folder plus the
   repository's name.
2. It asks first, and `--yes` answers.

#### Review copies

When the pull request's own branch cannot be used, the agent needs a separate review copy,
and `--review-copy` is how you agree to one.

- If dux knows up front, it says so and refuses before it clones or adds anything. Run it
  again with `--review-copy`.
- If it only turns out after the clone or the add, the project stays. Run the command again
  with `--review-copy` (and `--path` naming that project's folder, or `--project`).

## Output

Every `ls` prints an aligned table with a header row. Two flags change that:

- `--format json` prints one JSON array of objects, with more fields than the table has
  room for.
- `-q` prints only each row's id, one per line, ready for `xargs`. What counts as the id
  depends on the list: for agents, tabs, terminals and projects it is their id, and for
  every other list it is the name, path or link that identifies the row.

`dux agents ls`, for example, has the columns `ID`, `NAME`, `PROJECT`, `WORKTREE`,
`PROVIDER`, `STATE`, `TABS` (running of total) and `BROWSERS`. An agent's state is
`active`, `detached` or `exited`, or `removing` while its deletion is still running.
`show` prints one field per line. `dux projects show` prints a startup command that spans
several lines, or starts with a double quote, as one JSON string on its line, and
`startup_command_set` says whether the project has one at all.

An agent's pull requests have no column in that table. `dux agents show` prints the one
its banner shows as `pull_request` (`#418 open https://…`), every one it shows, in order,
as `pull_requests` (`#418 open store-tab-rows https://…`, or
`acme/infra#77 open attached https://…` for one attached from another repository), and the
hidden ones as `pull_requests_hidden`. In `dux agents ls --format json`, each agent's
`pull_requests` is how many it shows and `pull_request` is the shown one, so a script can
pick agents without a `show` for each.

> [!NOTE]
> `BROWSERS` counts the browsers with the agent open now, under the take-over card or not,
> plus every one whose connection to it was lost while it drove the agent, within the last
> `[server] presence_grace_seconds` and while nobody has driven it since (see below). Each browser counts once however many tabs
> or terminals it has open. So it can be higher than the count on the agent's row in the
> terminal UI, which shows only the browsers that have it open right now.

`dux terminals ls` has the columns `ID`, `LABEL`, `OWNER`, `ROW`, `TAB`, `STATE`,
`RUNNING` and `BROWSERS`. `STATE` is `open`, or `closing` for a terminal you closed whose
shell has not exited yet; a closing terminal shows nothing under `RUNNING` and `BROWSERS`.
A project or standalone terminal is a tab of a row of the agents list: `ROW` is that row's
id, which stays the same however many of its tabs close, and `TAB` is the terminal's place
among the row's tabs, such as `2/3`, counting the closing ones. An agent's own terminals
sit with the agent and leave both blank. `--row` on `add` and `rm` takes the row's id, or
the id or name of any terminal in it. A row holds at most `[ui] agent_tabs_max` open tabs,
as an agent does: one more is refused, and its closing tabs do not count. Closing the
row's last tab closes the row, which stays in the list as closing until its shell has
exited. Its `BROWSERS` counts the same way, for the browsers with the terminal open. A
browser with any of an agent's tabs or terminals open counts on every terminal of that
agent, because the whole agent is one row, and one with any tab of a terminal open counts
on every tab of that terminal. Only the ones driving it, or that lost their connection
while driving it, hold up closing it (see below).

## Changes ask first, and wait until they are done

A change asks before it does anything, and the question names the dux it is about to
change:

```text
Delete agent fix-login on this machine's dux? [y/N]
```

`--yes` answers for you. Without a terminal to ask on (a script, a pipe, cron), a change
with no `--yes` is refused and nothing happens.

Then it waits until the change has really finished, not just started, and prints how it
went: a deleted agent's worktree is gone and its branch is deleted or kept before the
command returns. If part of a change failed, the command says which part and exits 1.

Changing an agent's provider or auto-reopen, a tab's provider, a project's settings or
one of its environment variables, every `dux providers` change, and removing a worktree or
a left-over folder are done before dux answers, so they have no separate operation to
follow and take no `--no-wait` or `--wait-timeout`. When dux answers that a project
setting, an environment variable or a provider change is still being written to
`config.toml` (the disk is slow, or another program holds the file), `dux projects set`,
`dux projects env` and `dux providers` wait the usual time for that write to end and print
how it ended; a wait that runs out says the outcome is unknown and exits 6. While that
write runs, another change to the same project (its settings or any of its environment
variables), setting or provider list is refused, exit 3, and nothing of it is saved; run it
again once the write has ended. `dux agents rename` is followed as an operation
like any other change; with `--rename-branch` the branch moves on a worker after dux
accepts it, so the command waits for git's outcome and offers the same two flags. So do
`dux projects set-base`, `dux agents recreate` and `dux agents startup rerun`: each waits
for the checkout or the run itself, not for dux to accept it. With `--no-wait`, a rerun
still running prints only its id on standard output, like every other change, and says on
standard error that it started and how to read its log. `dux reload`
waits for the running dux's verdict on the file and takes the same two flags, but asks
nothing first.

- `--no-wait` prints the change's id and returns at once.
- `--wait-timeout <seconds>` waits a different time than usual. The usual time is
  `[cli] wait_timeout_seconds` (10 minutes). No wait lasts more than a day; see
  [Configuration](/docs/configuration#how-long-a-command-waits-cli).
- A wait that runs out says the outcome is unknown, prints the id, and exits 6. The change
  has not been stopped: it carries on, and `dux operations show <id>` tells you how it
  ends.
- A change whose answer is lost (the connection drops after the change was sent), whose
  answer says dux stopped answering before reporting the outcome, that is answered with a
  500, 502 or 504 carrying no dux reason (such as from a proxy in front of dux), or that
  gets a success answer that is not the one a change gets may or may not have been made,
  so it also exits 6. Check before running it again.

> [!NOTE]
> A second `dux agents add` that runs while another agent is still being created waits for
> that creation to finish (within the same wait time), then creates its own and says it
> waited. If the wait runs out first, it never starts its own: it is refused and exits 3.
> With `--no-wait` it is refused at once, as the browser and the terminal UI refuse it.

dux keeps a finished change's outcome for `[server] operation_retention_seconds` (30
minutes by default), in memory, so a restart forgets them all.

One thing changes at a time. Changing an agent, tab, terminal or project that another
change is still working on, from anywhere, is refused with what is in the way.

## Nobody gets cut off by accident

Deleting or stopping an agent, starting one with `--force`, recreating its working copy
with `--restart-tabs`, closing or stopping a tab, closing a terminal and removing a
project are refused while somebody else is using what they would end: the
terminal UI showing it with no take-over card over it, or a browser that was driving it and
looking at it when its connection dropped, while nobody has driven it since. A device driving it is refused as below instead,
and a browser or terminal UI that only shows the take-over card is in nobody's way. The
refusal lists them:

```text
Someone was using this until their connection dropped a moment ago:
  a browser at 100.101.102.103, lost its connection while in tab <tab id>
Nothing was changed. Wait for them to come back and close it, or for the presence grace to run out, or add --dangerously-ignore-connected to go ahead anyway.
```

`--dangerously-ignore-connected` goes ahead anyway. `--yes` never does: it answers the
question, it does not decide that cutting someone off is fine. A phone that went to sleep
while driving the agent keeps counting as connected for `[server] presence_grace_seconds` (5 minutes
by default), so the agent you are working on from the couch stays protected, until another
device takes it over.

> [!IMPORTANT]
> The command line has no screen of its own, so it is never the one connected. If the
> terminal UI shows the agent you are deleting from a shell with no take-over card over it,
> the terminal UI is in the way, and the command is refused until you add the flag.

### An agent another device is driving

One device at a time drives an agent together with its tabs and terminals, or a project or
standalone terminal together with every tab of it (see [The workspace in the browser](/docs/web-workspace)). While one
does, a change to it from the command line is refused, naming the device:

```text
This agent is being driven from Chrome on macOS right now, and only the device driving it can change it, so dux did not make the change. Take it over on this device first, then try again.
The command line cannot take over. Add --dangerously-ignore-connected to make the change anyway.
```

That covers `dux agents start`, `stop`, `rm`, `rename`, `set`, `recreate` and
`startup rerun`, `dux agents tabs add`, `set`, `start`, `stop`, `make-first`, `move` and `rm`,
`dux terminals add --agent` and `--row`, and `dux terminals rm`, with or without `--row`.
It also covers a command that would reach a driven agent without naming it:
`dux projects rm` on the project it is in, `dux projects set-base` on the project whose
folder it works in, `dux agents start` or `recreate --restart-tabs` on another agent
that runs in the same worktree, which would stop it, and `dux providers rename` and `rm` on
a provider the agent uses; the refusal then names that agent. The command exits 3. The same flag,
`--dangerously-ignore-connected`, makes the change anyway. While nobody is driving, nothing
is refused on this account.

## Resources kept in config.toml

Macros, providers, keys, themes and the global environment live in `config.toml`, so on
this machine their listings read the file itself, whether dux is running or not.

Changes (`dux macros add` and `rm`, `dux env set` and `rm`, and `dux providers add`,
`edit`, `rename`, `rm` and `set-default`) go through the running dux when there is one, so
they apply at once, in the terminal UI and in every browser. With no dux running they edit
the file, keeping its comments and any keys you added by hand, and apply the next time dux
starts. Until such a change has been confirmed and written, dux cannot start on this
machine (it says another dux is running and names the command's process), and a command
that needs the running dux is refused with exit 3, saying the edit is in progress.

A provider change follows the same rules, and is refused with the same words, whether the
running dux makes it or the file is edited; a change those rules refuse is refused before
anything is asked. Through a running dux it is refused, exit 3, when the provider list
changed after the command read it, and nothing is saved; run it again. Any provider change
is refused, exit 3, while dux is reloading its configuration, and a rename or removal also
while dux is in the middle of another change to an agent, a tab or a project; nothing is
saved, and the same command works again shortly. A provider save that could not be
written to `config.toml`, or was written there but could not be recorded in dux's session
database, prints dux's sentence and exits 1; when recording it failed it says what stayed
in `config.toml`, whether dux reloaded it, and asks you to check each agent's provider
before starting it again.
Renaming or removing a provider asks first, naming every project, agent and tab that uses
it, and is refused, exit 3, while another device drives an agent that uses it, unless you
add `--dangerously-ignore-connected`. With dux stopped, the file holds only the projects:
the agents and tabs are in dux's session database, which only a running dux changes, so
any that used a renamed or removed provider keep its name, and when dux starts it runs the
default provider for new agents in its place and says so. A project that `config.toml`
lists without a default provider, or does not list at all, takes its default provider from
that database when dux starts, so it may keep the old name the same way. With dux stopped,
every other provider's section of the file is left exactly as it was.

Keys and themes are read-only here: change them in the terminal UI or the file. After
editing the file by hand, `dux reload` makes the running dux take it on and says whether
it did.

The environment's values are usually secrets, so they are treated like it:

- `dux env ls` prints only the names. `--show` prints the values too.
- `dux env set <name>` asks for the value without echoing it, or reads it from a pipe with
  `--stdin`. It never takes the value as an argument, where shell history would keep it.
  Reading from a pipe leaves no terminal to confirm on, so `--stdin` always needs `--yes`.
- A project's variables are saved in `config.toml` and in dux's database, and
  `dux projects env` changes them only through the running dux, so it needs dux running
  even though they are in the file. It treats them the same way: `ls` prints names unless
  `--show` is given, and `set` asks for the value or reads it with `--stdin`.

A macro whose name is anything other than letters, digits, `_` and `-` keeps its text
hidden, the same rule `dux config get` follows:

- `ls` lists it under a placeholder name.
- `dux macros show '<name>'` finds it by its real name but prints only that placeholder and
  its surface.
- `ls -q` leaves it out, since a placeholder is no id another command takes, and says on
  stderr how many it left out.
- The macro editor in the browser shows it in full.

## Another machine's dux

A dux serving the web UI on another machine can be driven from here too. Save it once:

```bash
dux remote add box https://box.tailnet-name.ts.net
dux remote login box        # only if it asks for a password
dux --remote box agents ls
```

| Command | What it does |
|---|---|
| `dux remote add <name> <url>` | Saves a remote. |
| `dux remote ls` | The saved remotes, which one is the default, and which you are signed in to. |
| `dux remote rm <name>` | Forgets a remote and drops its sign-in here, without telling the remote; that sign-in then ends there once it goes unused. `logout` first to end it at once. |
| `dux remote default <name>`, `default --unset` | Picks the remote used when none is named, or goes back to this machine. |
| `dux remote login [<name>]`, `logout [<name>]` | Signs in with that dux's [web password](/docs/web-login), or out. |

The commands that talk to a dux take two flags, before or after the command's own words,
and `dux config` takes them before the word `config`. Starting dux or `dux server` takes
neither:

- `--remote <name>` talks to that saved remote.
- `--local` talks to this machine's dux, whatever else says otherwise.

Which dux a command talks to is decided in this order:

1. `--local`
2. `--remote`
3. the `DUX_REMOTE` environment variable (set in your shell profile, it works as
   set-and-forget)
4. the default remote
5. this machine

Whatever is chosen is used: a remote that does not answer stops the command, and it never
quietly tries this machine instead.

> [!WARNING]
> `dux config` always edits this machine's `config.toml`. With a remote selected, through
> `DUX_REMOTE` or a default, it refuses, so you never think you changed the other
> machine. Run `dux --local config …` to go ahead.

`dux config` reads the saved remotes only to learn whether one is selected, and that
includes `dux config reset`: with a default remote saved, it refuses like every other
`dux config` command. If that file cannot be read, `dux config` stops and names it:
`dux --local config …` goes ahead without it, and `dux config reset` goes ahead past it
(a reset removes it).

The listings of macros, providers, keys, themes and the environment come from the remote's
own config when a remote is selected, and so do the changes to macros, providers and the
environment. A remote that does not answer stops the command; it never edits this
machine's file instead.

### Signing in

A remote that does not ask this machine for a password needs no sign-in: commands reach it
as they are. That covers a dux on your tailnet with the default `require = "network"`, and
any dux with no password at all. One that does ask stops with exit 5 when this machine needs
a sign-in there (none saved, or the saved one ended):

```text
box asks for its password; run "dux remote login box"
```

`dux remote login` asks for the password without echoing it, or reads it from a pipe with
`--stdin`. Wrong guesses count like wrong guesses on the sign-in page, slow-downs
and bans included.

A sign-in stays good until:

- it goes unused for `[server.auth] cli_token_idle_days` on that dux (30 by default);
- you run `dux remote logout`, which says so when the sign-in had already ended there;
- the password changes, which signs every command line out at once.

Signing in again where you already were ends the earlier sign-in on that dux. If it cannot
be ended, `dux remote login` says so, keeps the new one, and the earlier one ends on its
own once it goes unused.

### When the remote's address changes hands

A remote remembers which dux it signed in to (or, saved before it knew, the first dux it
reaches). If a different dux answers at that URL later, say because yours moved to another
port, the command stops before anything else, password included:

```text
box (https://box.tailnet-name.ts.net) is now a different dux than the one this remote signed in to
Run "dux remote login box" to use it.
```

`dux remote login box` makes the dux there the one `box` means from now on. If a program
that isn't dux answers instead, the command says `box (https://…) answers, but not as dux (HTTP status 200).`
rather than printing an HTML page; when the other server sent a short plain message of its own,
the command quotes it in a following `It said: "…".` sentence. When a non-dux server answers a
change with 500, 502 or 504, the command says whether the change was made is unknown and tells
you to check before running it again.

> [!WARNING]
> Saved remotes and their sign-ins are kept in `remotes.toml` in the config folder,
> readable only by you, never in `config.toml`. Neither file is safe to paste into a bug
> report: `config.toml` holds your environment's secrets and the password hash. Paste the
> plain `dux config diff` summary instead. `dux config reset` removes `remotes.toml`.

### Plain HTTP

`https://` works everywhere. Plain `http://` is accepted only to this machine and to
Tailscale addresses and `.ts.net` names, where the connection is already encrypted. Any
other plain-HTTP address is refused, because your password would cross the network in the
clear; add `--insecure` to `dux remote add` if you trust every network in between, and
every login to it then says so.

> [!IMPORTANT]
> Tailscale's IPv4 addresses (`100.64.0.0/10`) are shared with ordinary carrier networks,
> which do not encrypt anything. So plain HTTP to one, written as an address or reached
> through a `.ts.net` name, goes out only while this machine has an address in that range
> itself, which is what being on the tailnet looks like. Off the tailnet, adding the remote
> and every command that uses it are refused; use `https://`, or `--insecure` if you trust
> the networks in between.

URLs carrying a user name or password, a query or a fragment are refused too. A remote is
saved as its address alone, and its password is asked for at `dux remote login`.

The remote has to accept the name you reach it by. A name it does not know is refused by
that dux before anything else; add it to its `[server] allowed_hosts`.

## Exit codes

Scripts can rely on these:

| Code | Meaning |
|---|---|
| `0` | It worked. |
| `1` | The change failed or partly failed, what was named does not exist, the password is wrong, this address is banned, or `[server.auth]` is broken on the server. |
| `2` | The command line is wrong: a bad flag, a name two things share, an unknown remote. |
| `3` | Refused: dux understood the request and did not do it; the sentence it printed says why and what to do next. |
| `4` | dux isn't running, or does not answer (including a read, sign-in or sign-out answered 502, 503 or 504 with no dux reason, or a change answered 503 with no dux reason). |
| `5` | The remote asks for its password and this machine needs a sign-in there (none saved, or the saved one ended); sign in with `dux remote login`. |
| `6` | The outcome is unknown: the wait ran out and the change keeps running, or a change was sent and its answer was lost, said dux stopped answering before reporting the outcome, was a 500, 502 or 504 with no dux reason, or was a success answer that is not the one a change gets. |

Too many sign-in attempts (rate limited) exits 3; a wrong password, a banned address or a
broken `[server.auth]` on the server exits 1; a 502, 503 or 504 with no dux reason exits 4
for a read, sign-in or sign-out and for a change answered 503, and a 500, 502 or 504 with
no dux reason exits 6 for a change.

`dux operations show <id>` exits 0 for a change that succeeded, 1 for one that failed or
partly failed, and 6 for one still running.
