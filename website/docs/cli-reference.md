---
title: Command line reference
description: Every dux command, subcommand, argument and flag, with the same help text --help prints.
group: Reference
order: 90
editSource: crates/dux/src/commands.rs
---

<!-- Generated from the dux command line's own definitions; do not edit by hand. The help of the `dux config` subcommands is defined in crates/dux-tui/src/config_spec.rs. -->

Every command dux has, with the same text `dux <command> --help` prints. For how the
commands fit together, and examples, see [The command line](/docs/command-line).

## Flags every command takes

| Flag | Value | Description |
|---|---|---|
| `--remote` | `<NAME>` | Talk to this saved remote instead of the local dux. |
| `--local` |  | Talk to the dux on this machine, whatever a saved default says. |
| `-h`, `--help` | | Print the help for the command. |
| `-V`, `--version` | | Print the version; `dux` alone takes it. |

`dux config` is the exception: it reads `--local` only before the word `config`, and it refuses `--remote` (and any selected remote) unless `--local` is given, because it always edits this machine's file.

## Environment variables

| Variable | Description |
|---|---|
| `DUX_HOME` | Override the config directory (must be an absolute path). When unset, defaults to:<br>macOS: \~/.dux/<br>Linux: $XDG_CONFIG_HOME/dux/ or \~/.config/dux/ |
| `DUX_REMOTE` | The saved remote to talk to when neither `--remote` nor `--local` is given. It wins over the default set with `dux remote default`. |

## Exit codes

| Code | Meaning |
|---|---|
| `0` | success |
| `1` | the change failed or partly failed, what was named does not exist, the password is wrong, this address is banned, or `[server.auth]` is broken on the server |
| `2` | the command line is wrong: a bad flag, a name two things share, an unknown remote |
| `3` | refused: dux understood the request and did not do it; the sentence it printed says why and what to do next |
| `4` | dux isn't running, or does not answer (including a read, sign-in or sign-out answered 502, 503 or 504 with no dux reason, or a change answered 503 with no dux reason) |
| `5` | the remote asks for its password and this machine needs a sign-in there (none saved, or the saved one ended); sign in with `dux remote login` |
| `6` | the outcome is unknown: the wait ran out and the change keeps running, or a change was sent and its answer was lost, said dux stopped answering before reporting the outcome, was a 500, 502 or 504 with no dux reason, or was a success answer that is not the one a change gets |

## `dux`

Terminal and web UI for AI worktree sessions, and a command line for their state. Run with no command to launch the terminal UI.

```text
dux [OPTIONS] [COMMAND]
```

- [`dux server`](#dux-server): Serve the web UI without the terminal UI, or inspect a running server.
- [`dux config`](#dux-config): Manage the configuration file on this machine.
- [`dux reload`](#dux-reload): Ask the running dux to read its config.toml again and print how it took it: applied, partly applied, or refused with its settings kept. It changes no setting, so unlike `dux config` it goes to whichever dux `--remote`, `DUX_REMOTE` or the saved default names.
- [`dux projects`](#dux-projects): Projects dux knows about.
- [`dux agents`](#dux-agents): Agents, their tabs and their worktrees.
- [`dux terminals`](#dux-terminals): Terminals, project-owned, agent-owned and standalone.
- [`dux macros`](#dux-macros): Macros from config.toml.
- [`dux providers`](#dux-providers): Providers from config.toml.
- [`dux keys`](#dux-keys): Keybindings from config.toml.
- [`dux themes`](#dux-themes): Themes dux can load.
- [`dux env`](#dux-env): The global environment from config.toml.
- [`dux remote`](#dux-remote): Saved remote duxes and the sign-ins for them.
- [`dux operations`](#dux-operations): Look up a change that was started earlier.

## `dux server`

Serve the web UI without the terminal UI, or inspect a running server.

Run the dux web UI without the terminal UI. The web UI has one optional
password for one owner, and everyone who gets in shares the one workspace. Set
it with `dux config set server.auth.password`; [server.auth] require decides
who is asked for it (by default everyone but this machine and your tailnet).
With no password, anyone who can reach a non-loopback address controls your
agents and terminals, and dux says so loudly as it starts.

```text
dux server [OPTIONS] [COMMAND]
```

| Flag | Value | Description |
|---|---|---|
| `--bind` | `<ADDR:PORT>` | Bind this exact address, overriding [server] host and port. An IP:port address (hostnames are NOT resolved), e.g. 0.0.0.0:3890. |
| `--port` | `<PORT>` | Override [server] port only (ignored when `--bind` is set). dux binds host:port, and the machine's Tailscale address unless disabled. |
| `--no-tailscale` |  | Skip Tailscale detection this run (serve the configured host only). |

- [`dux server logs`](#dux-server-logs): Show the server's log: the last lines of server.log, read from the file when dux is not running.
- [`dux server connections`](#dux-server-connections): The connections attached to the server.

### `dux server logs`

Show the server's log: the last lines of server.log, read from the file when dux is not running.

```text
dux server logs [OPTIONS]
```

| Flag | Value | Description |
|---|---|---|
| `-f`, `--follow` |  | Keep printing new lines as they are written, until interrupted. |
| `--lines` | `<N>` | How many of the last lines to start from. Default: `100`. |

### `dux server connections`

The connections attached to the server.

```text
dux server connections [OPTIONS] <COMMAND>
```

- [`dux server connections ls`](#dux-server-connections-ls): List the connections.

### `dux server connections ls`

Also: `list`

List the connections.

```text
dux server connections ls [OPTIONS]
```

| Flag | Value | Description |
|---|---|---|
| `--format` | `<FORMAT>` | How to print the list: `table` to read, `json` for a script. One of `table`, `json`. Default: `table`. |
| `-q`, `--quiet` |  | Print only what identifies each row, one per line: an id, a name, a path or a link. |

## `dux config`

Manage the dux configuration file.

```text
dux config <COMMAND>
```

- [`dux config path`](#dux-config-path): Print the config file path.
- [`dux config get`](#dux-config-get): Print one setting's value, for example `dux config get server.port`.
- [`dux config set`](#dux-config-set): Change one setting, keeping the file's comments, and have a running dux reload, saying whether it worked (exit 1 if it refused or half applied, 3 if something was in the way, 6 if it is not known whether it reloaded).
- [`dux config diff`](#dux-config-diff): Show settings that differ from defaults (summary; [env] and project details are summarized, never printed, so it is safe to paste into a bug report).
- [`dux config reset`](#dux-config-reset): Remove config, logs and saved remotes (keeps agents and worktrees).
- [`dux config regenerate`](#dux-config-regenerate): Preview a fresh default config (shows diff; [env] and other sensitive values are hidden unless you add `--show`).
- [`dux config restore-docs`](#dux-config-restore-docs): Preview re-adding the explanatory comments to your config, keeping every value you have set (hides values like regenerate; `--show` reveals them).

### `dux config path`

Print the config file path.

```text
dux config path
```

### `dux config get`

Print one setting's value, for example `dux config get server.port`.

```text
dux config get [OPTIONS] <SETTING>
```

| Argument | Description |
|---|---|
| `<SETTING>` | Required. The setting's dotted name, for example `server.port`. |

| Flag | Value | Description |
|---|---|---|
| `--show` |  | Values that can hold secrets (env, projects) need `--show`. |

### `dux config set`

Change one setting, keeping the file's comments, and have a running dux reload, saying whether it worked (exit 1 if it refused or half applied, 3 if something was in the way, 6 if it is not known whether it reloaded).

`dux config set server.auth.password` sets the web UI password: asked for twice without echo, with a strength meter. Never a command-line argument; add `--stdin` to pipe it in instead. env.\<NAME\> values are asked for the same way.

```text
dux config set [OPTIONS] <SETTING> [VALUE]
```

| Argument | Description |
|---|---|
| `<SETTING>` | Required. The setting's dotted name, for example `server.port`. |
| `<VALUE>` | Optional. The new value. Lists are one TOML array: `'["a", "b"]'`. A value that starts with two dashes goes after `--`. Left out for the password and env.\<NAME\> values, which are asked for. |

| Flag | Value | Description |
|---|---|---|
| `--stdin` |  | Pipe the password or an env.\<NAME\> value in instead of being asked for it. |

### `dux config diff`

Show settings that differ from defaults (summary; [env] and project details are summarized, never printed, so it is safe to paste into a bug report).

```text
dux config diff [OPTIONS]
```

| Flag | Value | Description |
|---|---|---|
| `--raw` |  | Show a unified diff against the default config. This prints the WHOLE config, [env] values included: redact it before sharing. |

### `dux config reset`

Remove config, logs and saved remotes (keeps agents and worktrees).

```text
dux config reset [OPTIONS]
```

| Flag | Value | Description |
|---|---|---|
| `--all` |  | Full factory reset: remove config, logs, saved remotes, sessions, and worktrees (deletes nothing if a program dux started still runs). |

### `dux config regenerate`

Preview a fresh default config (shows diff; [env] and other sensitive values are hidden unless you add `--show`).

```text
dux config regenerate [OPTIONS]
```

| Flag | Value | Description |
|---|---|---|
| `--yes` |  | Overwrite the config file with fresh defaults. |
| `--show` |  | Show [env] and other sensitive values in the preview. |

### `dux config restore-docs`

Preview re-adding the explanatory comments to your config, keeping every value you have set (hides values like regenerate; `--show` reveals them).

```text
dux config restore-docs [OPTIONS]
```

| Flag | Value | Description |
|---|---|---|
| `--yes` |  | Apply it (writes a timestamped backup first). |
| `--show` |  | Show the hidden values in the preview. |

## `dux reload`

Ask the running dux to read its config.toml again and print how it took it: applied, partly applied, or refused with its settings kept. It changes no setting, so unlike `dux config` it goes to whichever dux `--remote`, `DUX_REMOTE` or the saved default names.

```text
dux reload [OPTIONS]
```

| Flag | Value | Description |
|---|---|---|
| `--no-wait` |  | Print the operation id and return without waiting for the change. |
| `--wait-timeout` | `<SECONDS>` | Wait at most this many seconds for the change to finish (at most a day). Not with `--no-wait`. |

## `dux projects`

Projects dux knows about.

```text
dux projects [OPTIONS] <COMMAND>
```

- [`dux projects ls`](#dux-projects-ls): List projects.
- [`dux projects show`](#dux-projects-show): Show one project.
- [`dux projects set`](#dux-projects-set): Change a project's settings: the provider its new agents use, whether its agents may reopen when dux starts, and the startup command run in each new worktree.
- [`dux projects add`](#dux-projects-add): Add a project from a path and print its id last.
- [`dux projects rm`](#dux-projects-rm): Remove a project. Its agents' worktrees stay on disk unless `--delete-worktrees` is given.
- [`dux projects set-base`](#dux-projects-set-base): Switch a project's folder to another branch and make it the branch new agents start from. Asks first, naming the project and the branch, and prints how the checkout ended: git refuses a switch that would lose uncommitted changes in the folder, and a branch an agent has checked out cannot be the base.
- [`dux projects worktrees`](#dux-projects-worktrees): The worktrees of a project.
- [`dux projects leftovers`](#dux-projects-leftovers): The folders a worktree removal left behind.
- [`dux projects env`](#dux-projects-env): The environment variables a project's agents and terminals start with, on top of the global ones.
- [`dux projects startup`](#dux-projects-startup): The startup command a project runs in each new worktree.
- [`dux projects move`](#dux-projects-move): Place a project among projects.

### `dux projects ls`

Also: `list`

List projects.

```text
dux projects ls [OPTIONS]
```

| Flag | Value | Description |
|---|---|---|
| `--format` | `<FORMAT>` | How to print the list: `table` to read, `json` for a script. One of `table`, `json`. Default: `table`. |
| `-q`, `--quiet` |  | Print only what identifies each row, one per line: an id, a name, a path or a link. |

### `dux projects show`

Show one project.

```text
dux projects show [OPTIONS] <PROJECT>
```

| Argument | Description |
|---|---|
| `<PROJECT>` | Required. A project's id or name; a name two projects share is refused with both ids. |

### `dux projects set`

Change a project's settings: the provider its new agents use, whether its agents may reopen when dux starts, and the startup command run in each new worktree.

```text
dux projects set [OPTIONS] <--provider <NAME>|--inherit-provider|--auto-reopen|--no-auto-reopen|--startup-command <COMMAND>|--no-startup-command> <PROJECT>
```

| Argument | Description |
|---|---|
| `<PROJECT>` | Required. A project's id or name; a name two projects share is refused with both ids. |

| Flag | Value | Description |
|---|---|---|
| `--provider` | `<NAME>` | The provider new agents in this project run. |
| `--inherit-provider` |  | Use the global default provider for new agents in this project. |
| `--auto-reopen` |  | Allow this project's agents to reopen when dux starts; an agent reopens only while the global auto-reopen setting is on and the agent allows it. |
| `--no-auto-reopen` |  | Do not reopen this project's agents when dux starts. |
| `--startup-command` | `<COMMAND>` | The command run in each new agent worktree before its provider starts. |
| `--no-startup-command` |  | Run no startup command in new agent worktrees. |
| `--yes` |  | Do not ask for confirmation (required without a terminal). |

### `dux projects add`

Add a project from a path and print its id last.

```text
dux projects add [OPTIONS] <PATH>
```

| Argument | Description |
|---|---|
| `<PATH>` | Required. The folder of the repository to add, on the machine dux runs on. |

| Flag | Value | Description |
|---|---|---|
| `--name` | `<NAME>` | The project's name (the folder's name by default). |
| `--checkout-default` |  | Check the repository's default branch out first. |
| `--init` |  | Make a plain folder a git repository first, with a first commit. |
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--no-wait` |  | Print the operation id and return without waiting for the change. |
| `--wait-timeout` | `<SECONDS>` | Wait at most this many seconds for the change to finish (at most a day). Not with `--no-wait`. |

### `dux projects rm`

Also: `remove`

Remove a project. Its agents' worktrees stay on disk unless `--delete-worktrees` is given.

```text
dux projects rm [OPTIONS] <PROJECT>
```

| Argument | Description |
|---|---|
| `<PROJECT>` | Required. A project's id or name; a name two projects share is refused with both ids. |

| Flag | Value | Description |
|---|---|---|
| `--delete-worktrees` |  | Also delete its agents and their worktrees. |
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--no-wait` |  | Print the operation id and return without waiting for the change. |
| `--wait-timeout` | `<SECONDS>` | Wait at most this many seconds for the change to finish (at most a day). Not with `--no-wait`. |
| `--dangerously-ignore-connected` |  | Go ahead even though another device is driving the agent or terminal, or lost its connection while driving it. |

### `dux projects set-base`

Switch a project's folder to another branch and make it the branch new agents start from. Asks first, naming the project and the branch, and prints how the checkout ended: git refuses a switch that would lose uncommitted changes in the folder, and a branch an agent has checked out cannot be the base.

```text
dux projects set-base [OPTIONS] <PROJECT> <BRANCH>
```

| Argument | Description |
|---|---|
| `<PROJECT>` | Required. A project's id or name; a name two projects share is refused with both ids. |
| `<BRANCH>` | Required. The branch to check out: a local branch, or one only origin has, which gets a local branch tracking it. |

| Flag | Value | Description |
|---|---|---|
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--no-wait` |  | Print the operation id and return without waiting for the change. |
| `--wait-timeout` | `<SECONDS>` | Wait at most this many seconds for the change to finish (at most a day). Not with `--no-wait`. |
| `--dangerously-ignore-connected` |  | Go ahead even though another device is driving the agent or terminal, or lost its connection while driving it. |

### `dux projects worktrees`

The worktrees of a project.

```text
dux projects worktrees [OPTIONS] <COMMAND>
```

- [`dux projects worktrees ls`](#dux-projects-worktrees-ls): List a project's worktrees.
- [`dux projects worktrees rm`](#dux-projects-worktrees-rm): Remove one of a project's worktrees that no agent has, with everything in its folder. Asks first, naming the project, the folder and the branch, and says what happens to the branch. With neither `--delete-branch` nor `--keep-branch`, the branch is kept, because the worktree manager cannot tell who made the branch of a worktree no agent has. A worktree an agent is using is refused: delete the agent instead. A worktree you made is refused too, since dux never removes one, and so is one dux made for another project or outside its worktrees directory.

### `dux projects worktrees ls`

Also: `list`

List a project's worktrees.

```text
dux projects worktrees ls [OPTIONS] <PROJECT>
```

| Argument | Description |
|---|---|
| `<PROJECT>` | Required. A project's id or name; a name two projects share is refused with both ids. |

| Flag | Value | Description |
|---|---|---|
| `--format` | `<FORMAT>` | How to print the list: `table` to read, `json` for a script. One of `table`, `json`. Default: `table`. |
| `-q`, `--quiet` |  | Print only what identifies each row, one per line: an id, a name, a path or a link. |

### `dux projects worktrees rm`

Also: `remove`

Remove one of a project's worktrees that no agent has, with everything in its folder. Asks first, naming the project, the folder and the branch, and says what happens to the branch. With neither `--delete-branch` nor `--keep-branch`, the branch is kept, because the worktree manager cannot tell who made the branch of a worktree no agent has. A worktree an agent is using is refused: delete the agent instead. A worktree you made is refused too, since dux never removes one, and so is one dux made for another project or outside its worktrees directory.

```text
dux projects worktrees rm [OPTIONS] <PROJECT> <WORKTREE>
```

| Argument | Description |
|---|---|
| `<PROJECT>` | Required. A project's id or name; a name two projects share is refused with both ids. |
| `<WORKTREE>` | Required. The worktree: its folder's whole path, the folder's name, or its branch, as `dux projects worktrees ls` lists them. |

| Flag | Value | Description |
|---|---|---|
| `--delete-branch` |  | Delete the worktree's branch too. git refuses a branch another worktree has checked out, and the output says so. |
| `--keep-branch` |  | Keep the worktree's branch. |
| `--yes` |  | Do not ask for confirmation (required without a terminal). |

### `dux projects leftovers`

The folders a worktree removal left behind.

```text
dux projects leftovers [OPTIONS] <COMMAND>
```

- [`dux projects leftovers ls`](#dux-projects-leftovers-ls): List the folders a worktree removal left behind, with the branches each keeps, who made them, and whether dux can delete them.
- [`dux projects leftovers rm`](#dux-projects-leftovers-rm): Delete one left-over folder, with everything in it. Asks first, naming the folder and every branch it deletes, and saying which of them dux did not create; no branch is deleted unless asked for. When dux declines (something uses the folder, or it is not one dux left), its reason is printed and nothing is deleted.

### `dux projects leftovers ls`

Also: `list`

List the folders a worktree removal left behind, with the branches each keeps, who made them, and whether dux can delete them.

```text
dux projects leftovers ls [OPTIONS] <PROJECT>
```

| Argument | Description |
|---|---|
| `<PROJECT>` | Required. A project's id or name; a name two projects share is refused with both ids. |

| Flag | Value | Description |
|---|---|---|
| `--format` | `<FORMAT>` | How to print the list: `table` to read, `json` for a script. One of `table`, `json`. Default: `table`. |
| `-q`, `--quiet` |  | Print only what identifies each row, one per line: an id, a name, a path or a link. |

### `dux projects leftovers rm`

Also: `remove`

Delete one left-over folder, with everything in it. Asks first, naming the folder and every branch it deletes, and saying which of them dux did not create; no branch is deleted unless asked for. When dux declines (something uses the folder, or it is not one dux left), its reason is printed and nothing is deleted.

```text
dux projects leftovers rm [OPTIONS] <PROJECT> <FOLDER>
```

| Argument | Description |
|---|---|
| `<PROJECT>` | Required. A project's id or name; a name two projects share is refused with both ids. |
| `<FOLDER>` | Required. The folder: its whole path, its name, or a branch it keeps, as `dux projects leftovers ls` lists them. |

| Flag | Value | Description |
|---|---|---|
| `--delete-branch` | `<NAME>` | Delete this branch the folder keeps too, whoever made it; repeat it for each one. |
| `--delete-branches` |  | Delete every branch the folder keeps that dux created and can delete. A branch dux did not create, or whose origin it does not know, is kept unless named with `--delete-branch`. |
| `--yes` |  | Do not ask for confirmation (required without a terminal). |

### `dux projects env`

The environment variables a project's agents and terminals start with, on top of the global ones.

```text
dux projects env [OPTIONS] <COMMAND>
```

- [`dux projects env ls`](#dux-projects-env-ls): List a project's variable names; values are printed only with `--show`.
- [`dux projects env set`](#dux-projects-env-set): Set one variable of a project, leaving its others as they are; the value is asked for without echo, or read from stdin, never taken as an argument. A name or value no agent could start with is refused before anything is saved, and so is a value with a line break, since the browser's and the terminal UI's editors hold one variable per line. Agents and terminals already running keep what they started with.
- [`dux projects env rm`](#dux-projects-env-rm): Remove one variable of a project, leaving its others as they are. Asks first, naming the project and the variable.

### `dux projects env ls`

Also: `list`

List a project's variable names; values are printed only with `--show`.

```text
dux projects env ls [OPTIONS] <PROJECT>
```

| Argument | Description |
|---|---|
| `<PROJECT>` | Required. A project's id or name; a name two projects share is refused with both ids. |

| Flag | Value | Description |
|---|---|---|
| `--show` |  | Print the values too, which may be secrets. |
| `--format` | `<FORMAT>` | How to print the list: `table` to read, `json` for a script. One of `table`, `json`. Default: `table`. |
| `-q`, `--quiet` |  | Print only what identifies each row, one per line: an id, a name, a path or a link. |

### `dux projects env set`

Set one variable of a project, leaving its others as they are; the value is asked for without echo, or read from stdin, never taken as an argument. A name or value no agent could start with is refused before anything is saved, and so is a value with a line break, since the browser's and the terminal UI's editors hold one variable per line. Agents and terminals already running keep what they started with.

```text
dux projects env set [OPTIONS] <PROJECT> <NAME>
```

| Argument | Description |
|---|---|
| `<PROJECT>` | Required. A project's id or name; a name two projects share is refused with both ids. |
| `<NAME>` | Required. The variable's name, for example `DATABASE_URL`. |

| Flag | Value | Description |
|---|---|---|
| `--stdin` |  | Read the value from standard input. |
| `--yes` |  | Do not ask for confirmation (required without a terminal). |

### `dux projects env rm`

Also: `remove`

Remove one variable of a project, leaving its others as they are. Asks first, naming the project and the variable.

```text
dux projects env rm [OPTIONS] <PROJECT> <NAME>
```

| Argument | Description |
|---|---|
| `<PROJECT>` | Required. A project's id or name; a name two projects share is refused with both ids. |
| `<NAME>` | Required. The variable's name, as `dux projects env ls` lists it. |

| Flag | Value | Description |
|---|---|---|
| `--yes` |  | Do not ask for confirmation (required without a terminal). |

### `dux projects startup`

The startup command a project runs in each new worktree.

```text
dux projects startup [OPTIONS] <COMMAND>
```

- [`dux projects startup logs`](#dux-projects-startup-logs): Print the newest log of the project's startup command, from any of its agents' worktrees.

### `dux projects startup logs`

Print the newest log of the project's startup command, from any of its agents' worktrees.

```text
dux projects startup logs [OPTIONS] <PROJECT>
```

| Argument | Description |
|---|---|
| `<PROJECT>` | Required. A project's id or name; a name two projects share is refused with both ids. |

| Flag | Value | Description |
|---|---|---|
| `--list` |  | List the logs' names and times, newest first, instead of printing one. |
| `--name` | `<LOG>` | Print the log of this name, as `--list` shows it, instead of the newest. |

### `dux projects move`

Place a project among projects.

```text
dux projects move [OPTIONS] <PROJECT> <TO>
```

| Argument | Description |
|---|---|
| `<PROJECT>` | Required. A project's id or name; a name two projects share is refused with both ids. |
| `<TO>` | Required. Where to: `top`, `bottom`, `up`, `down`, or a position counted from 1. |

| Flag | Value | Description |
|---|---|---|
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--no-wait` |  | Print the operation id and return without waiting for the change. |
| `--wait-timeout` | `<SECONDS>` | Wait at most this many seconds for the change to finish (at most a day). Not with `--no-wait`. |

## `dux agents`

Agents, their tabs and their worktrees.

```text
dux agents [OPTIONS] <COMMAND>
```

- [`dux agents ls`](#dux-agents-ls): List agents.
- [`dux agents show`](#dux-agents-show): Show one agent.
- [`dux agents rename`](#dux-agents-rename): Rename an agent. With `--rename-branch` its git branch takes the new name too, and the question warns when the branch has a pushed copy or an open pull request that keeps the old name.
- [`dux agents set`](#dux-agents-set): Change an agent's settings: the provider it runs and whether it may reopen when dux starts. A provider change takes effect when the agent next starts; a running agent keeps its current provider.
- [`dux agents add`](#dux-agents-add): Create an agent and print its id last.
- [`dux agents rm`](#dux-agents-rm): Delete an agent. With no branch flag, only the branch dux made for the agent goes with the worktree, and only while dux can prove it is still that branch; every other branch is kept. With no folder flag, a standalone agent's folder goes only when dux created it and no other agent uses it.
- [`dux agents stop`](#dux-agents-stop): Stop everything an agent runs. Its programs are asked to shut down and given the configured grace to do it, unless `--force` is given.
- [`dux agents start`](#dux-agents-start): Start an agent, picking its conversation back up when its provider can.
- [`dux agents recreate`](#dux-agents-recreate): Recreate an agent's working copy whose folder is gone, by checking its branch out again at the same path. dux looks at the folder first, and a folder that is there is refused. A recreate is also refused for an agent in a worktree you made or in a standalone folder. It is refused once dux has found a folder at that path that it cannot confirm is the one it made. It is refused when dux has no live record of the worktree it made there. It is refused while git still registers a worktree there that is locked, or that is on a branch dux cannot show it created for the agent. Asks first, naming the agent, the folder and the branch, and prints how the checkout ended.
- [`dux agents startup`](#dux-agents-startup): The startup command of an agent's project, as it runs in the agent's worktree.
- [`dux agents tabs`](#dux-agents-tabs): An agent's provider tabs.
- [`dux agents prs`](#dux-agents-prs): An agent's pull requests: the ones dux found on the branches its worktree has been on, and the ones you attached from any repository.
- [`dux agents move`](#dux-agents-move): Place an agent in the sidebar, among the agents and terminal rows a person sees. It switches the sidebar's sort to your own manual order; a move that changes nothing says so and leaves the sort alone. Positions count every row the sidebar shows, and the agents that are not running count in their group at the bottom even when you have folded it away. `top` and `bottom` go as far as the sidebar can show the agent, so a running agent stays above the ones that are not; `up` and `down` move it one place the sidebar can show, past the next row you see. A position it cannot show the agent at is refused, naming the ones it can.
- [`dux agents sort`](#dux-agents-sort): Choose how the sidebar sorts the agents and terminal rows it shows.

### `dux agents ls`

Also: `list`

List agents.

```text
dux agents ls [OPTIONS]
```

| Flag | Value | Description |
|---|---|---|
| `--project` | `<PROJECT>` | Only the agents of this project. |
| `--worktrees` |  | Print only each agent's id and the folder it works in. |
| `--format` | `<FORMAT>` | How to print the list: `table` to read, `json` for a script. One of `table`, `json`. Default: `table`. |
| `-q`, `--quiet` |  | Print only what identifies each row, one per line: an id, a name, a path or a link. |

### `dux agents show`

Show one agent.

```text
dux agents show [OPTIONS] <AGENT>
```

| Argument | Description |
|---|---|
| `<AGENT>` | Required. An agent's id or name; a name two agents share is refused with both ids. |

### `dux agents rename`

Rename an agent. With `--rename-branch` its git branch takes the new name too, and the question warns when the branch has a pushed copy or an open pull request that keeps the old name.

```text
dux agents rename [OPTIONS] <AGENT> <NAME>
```

| Argument | Description |
|---|---|
| `<AGENT>` | Required. An agent's id or name; a name two agents share is refused with both ids. |
| `<NAME>` | Required. The new name; it follows the same rules as a branch name. |

| Flag | Value | Description |
|---|---|---|
| `--rename-branch` |  | Rename the agent's git branch to the new name as well. |
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--no-wait` |  | Print the operation id and return without waiting for the change. |
| `--wait-timeout` | `<SECONDS>` | Wait at most this many seconds for the change to finish (at most a day). Not with `--no-wait`. |
| `--dangerously-ignore-connected` |  | Go ahead even though another device is driving the agent or terminal, or lost its connection while driving it. |

### `dux agents set`

Change an agent's settings: the provider it runs and whether it may reopen when dux starts. A provider change takes effect when the agent next starts; a running agent keeps its current provider.

```text
dux agents set [OPTIONS] <--provider <NAME>|--auto-reopen|--no-auto-reopen> <AGENT>
```

| Argument | Description |
|---|---|
| `<AGENT>` | Required. An agent's id or name; a name two agents share is refused with both ids. |

| Flag | Value | Description |
|---|---|---|
| `--provider` | `<NAME>` | The provider the agent runs. |
| `--auto-reopen` |  | Allow this agent to reopen when dux starts; it reopens only while the global auto-reopen setting is on and its project allows it. |
| `--no-auto-reopen` |  | Do not reopen this agent when dux starts. |
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--dangerously-ignore-connected` |  | Go ahead even though another device is driving the agent, or lost its connection while driving it. |

### `dux agents add`

Create an agent and print its id last.

```text
dux agents add [OPTIONS] <--project <PROJECT>|--fork <AGENT>|--standalone <FOLDER>|--new-folder|--from-pr <PR>>
```

| Flag | Value | Description |
|---|---|---|
| `--project` | `<PROJECT>` | The project to create the agent in, on a new branch unless `--from-pr` or `--from-worktree` says otherwise. Not with `--fork` or `--standalone`. |
| `--name` | `<NAME>` | The agent's name, which is also its branch's name in a project. |
| `--existing-branch` |  | Create the agent on the branch of that name that already exists. Not with `--from-pr`, `--from-worktree`, `--fork` or `--standalone`. |
| `--from-pr` | `<PR>` | Create the agent from this pull request: a number or its address with `--project`, or an address or owner/repo#123 alone, which clones the repository (or adds a checkout of it) when no project has it. Not with `--from-worktree`, `--fork` or `--standalone`. |
| `--path` | `<FOLDER>` | The folder to clone the pull request's repository into, or the existing checkout of it to add as a project, when no project has it. By default the server's project-browser start folder plus the repository's name. Needs `--from-pr`, and not with `--project`. |
| `--review-copy` |  | Agree to a separate review copy of the pull request when its own branch cannot be used as it is (it has diverged, is checked out elsewhere, or could not be compared). Without this such a create is refused and nothing is made, because pushes from a copy land on the copy's branch and not on the pull request. Needs `--from-pr`. |
| `--from-worktree` | `<PATH>` | Create the agent on this worktree the project already has. Needs `--project`. |
| `--standalone` | `<FOLDER>` | Create a standalone agent in this folder of your own, with no project. Not with `--fork`. |
| `--new-folder` |  | Create a standalone agent in a new folder dux creates for it, named after `--name`, in the standalone agents folder ([defaults] `standalone_agents_directory`). A name whose folder is already there is refused, except a folder dux created for a start that was interrupted: while it holds only its marker file and nothing uses it, it is used again. Needs `--name`. |
| `--provider` | `<NAME>` | The provider a standalone agent runs (the global default otherwise). Not with `--project`, `--fork` or `--from-pr`. |
| `--fork` | `<AGENT>` | Fork this agent: a new worktree from its branch. |
| `--copy-uncommitted` |  | Copy the uncommitted changes of the project's checkout into the new worktree. Not with `--from-pr`, `--from-worktree`, `--fork` or `--standalone`. |
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--no-wait` |  | Print the operation id and return without waiting for the change. |
| `--wait-timeout` | `<SECONDS>` | Wait at most this many seconds for the change to finish (at most a day). Not with `--no-wait`. |

### `dux agents rm`

Also: `remove`

Delete an agent. With no branch flag, only the branch dux made for the agent goes with the worktree, and only while dux can prove it is still that branch; every other branch is kept. With no folder flag, a standalone agent's folder goes only when dux created it and no other agent uses it.

```text
dux agents rm [OPTIONS] <AGENT>
```

| Argument | Description |
|---|---|
| `<AGENT>` | Required. An agent's id or name; a name two agents share is refused with both ids. |

| Flag | Value | Description |
|---|---|---|
| `--delete-worktree` |  | Also remove the agent's worktree. |
| `--delete-folder` |  | Delete the standalone agent's folder too, with everything in it. Only a folder dux created for the agent can be: for a folder you chose the delete is refused. With neither `--delete-folder` nor `--keep-folder`, a folder dux created goes and a folder you chose stays. A folder another agent still uses always stays. Not with `--keep-folder` or `--delete-worktree`. |
| `--keep-folder` |  | Keep the standalone agent's folder, even one dux created for it. |
| `--delete-branch` |  | Delete the branch its worktree is on, at the commit it points at now. Needs `--delete-worktree`: git will not delete a branch a worktree still has checked out. Not with `--keep-branch`. |
| `--keep-branch` |  | Keep the branch its worktree is on. With `--delete-worktree`, the other branches it has been on are still decided as the delete dialog would tick them, unless `--keep-other-branches` or `--delete-other-branches` says otherwise. |
| `--delete-other-branches` |  | Delete every other branch its worktree has been on, each at the commit it points at now. Needs `--delete-worktree`, and not with `--keep-other-branches`. |
| `--keep-other-branches` |  | Keep every other branch its worktree has been on. With `--delete-worktree`, the branch it is on now is still decided as the delete dialog would tick it, unless `--keep-branch` or `--delete-branch` says otherwise. |
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--no-wait` |  | Print the operation id and return without waiting for the change. |
| `--wait-timeout` | `<SECONDS>` | Wait at most this many seconds for the change to finish (at most a day). Not with `--no-wait`. |
| `--dangerously-ignore-connected` |  | Go ahead even though another device is driving the agent or terminal, or lost its connection while driving it. |

### `dux agents stop`

Stop everything an agent runs. Its programs are asked to shut down and given the configured grace to do it, unless `--force` is given.

```text
dux agents stop [OPTIONS] <AGENT>
```

| Argument | Description |
|---|---|
| `<AGENT>` | Required. An agent's id or name; a name two agents share is refused with both ids. |

| Flag | Value | Description |
|---|---|---|
| `--force` |  | End every program the agent runs at once, without waiting for them to shut down. Whatever they were doing is cut off. |
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--no-wait` |  | Print the operation id and return without waiting for the change. |
| `--wait-timeout` | `<SECONDS>` | Wait at most this many seconds for the change to finish (at most a day). Not with `--no-wait`. |
| `--dangerously-ignore-connected` |  | Go ahead even though another device is driving the agent or terminal, or lost its connection while driving it. |

### `dux agents start`

Start an agent, picking its conversation back up when its provider can.

```text
dux agents start [OPTIONS] <AGENT>
```

| Argument | Description |
|---|---|
| `<AGENT>` | Required. An agent's id or name; a name two agents share is refused with both ids. |

| Flag | Value | Description |
|---|---|---|
| `--force` |  | End the provider if it is running and start it fresh, without resuming its conversation. |
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--no-wait` |  | Print the operation id and return without waiting for the change. |
| `--wait-timeout` | `<SECONDS>` | Wait at most this many seconds for the change to finish (at most a day). Not with `--no-wait`. |
| `--dangerously-ignore-connected` |  | Go ahead even though another device is driving the agent or terminal, or lost its connection while driving it. |

### `dux agents recreate`

Recreate an agent's working copy whose folder is gone, by checking its branch out again at the same path. dux looks at the folder first, and a folder that is there is refused. A recreate is also refused for an agent in a worktree you made or in a standalone folder. It is refused once dux has found a folder at that path that it cannot confirm is the one it made. It is refused when dux has no live record of the worktree it made there. It is refused while git still registers a worktree there that is locked, or that is on a branch dux cannot show it created for the agent. Asks first, naming the agent, the folder and the branch, and prints how the checkout ended.

```text
dux agents recreate [OPTIONS] <AGENT>
```

| Argument | Description |
|---|---|
| `<AGENT>` | Required. An agent's id or name; a name two agents share is refused with both ids. |

| Flag | Value | Description |
|---|---|---|
| `--restart-tabs` |  | Also stop the agent's running tabs whose program cannot follow the recreated folder, and start them again once it is back. |
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--no-wait` |  | Print the operation id and return without waiting for the change. |
| `--wait-timeout` | `<SECONDS>` | Wait at most this many seconds for the change to finish (at most a day). Not with `--no-wait`. |
| `--dangerously-ignore-connected` |  | Go ahead even though another device is driving the agent or terminal, or lost its connection while driving it. |

### `dux agents startup`

The startup command of an agent's project, as it runs in the agent's worktree.

```text
dux agents startup [OPTIONS] <COMMAND>
```

- [`dux agents startup rerun`](#dux-agents-startup-rerun): Run the project's startup command again in an agent's worktree, and print how the run ended. Its output goes to the agent's startup command logs. With `--no-wait` it prints the operation id, and says on standard error that the run started and how to read its log.
- [`dux agents startup logs`](#dux-agents-startup-logs): Print the newest log of the startup command in an agent's worktree. A standalone agent has no startup command, so it has no logs.

### `dux agents startup rerun`

Run the project's startup command again in an agent's worktree, and print how the run ended. Its output goes to the agent's startup command logs. With `--no-wait` it prints the operation id, and says on standard error that the run started and how to read its log.

```text
dux agents startup rerun [OPTIONS] <AGENT>
```

| Argument | Description |
|---|---|
| `<AGENT>` | Required. An agent's id or name; a name two agents share is refused with both ids. |

| Flag | Value | Description |
|---|---|---|
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--no-wait` |  | Print the operation id and return without waiting for the change. |
| `--wait-timeout` | `<SECONDS>` | Wait at most this many seconds for the change to finish (at most a day). Not with `--no-wait`. |
| `--dangerously-ignore-connected` |  | Go ahead even though another device is driving the agent or terminal, or lost its connection while driving it. |

### `dux agents startup logs`

Print the newest log of the startup command in an agent's worktree. A standalone agent has no startup command, so it has no logs.

```text
dux agents startup logs [OPTIONS] <AGENT>
```

| Argument | Description |
|---|---|
| `<AGENT>` | Required. An agent's id or name; a name two agents share is refused with both ids. |

| Flag | Value | Description |
|---|---|---|
| `--list` |  | List the logs' names and times, newest first, instead of printing one. |
| `--name` | `<LOG>` | Print the log of this name, as `--list` shows it, instead of the newest. |

### `dux agents tabs`

An agent's provider tabs.

```text
dux agents tabs [OPTIONS] <COMMAND>
```

- [`dux agents tabs ls`](#dux-agents-tabs-ls): List an agent's tabs.
- [`dux agents tabs add`](#dux-agents-tabs-add): Add a tab to an agent.
- [`dux agents tabs rm`](#dux-agents-tabs-rm): Close a tab. A tab already closing, whose program has not exited yet, is force-stopped at once.
- [`dux agents tabs set`](#dux-agents-tabs-set): Change the provider one tab runs. It takes effect when the tab next starts; a running tab keeps its current provider until then.
- [`dux agents tabs start`](#dux-agents-tabs-start): Start a tab.
- [`dux agents tabs stop`](#dux-agents-tabs-stop): Stop a tab.
- [`dux agents tabs make-first`](#dux-agents-tabs-make-first): Make a tab the agent's first tab: the one that starts and resumes the agent, whose provider becomes the agent's. Nothing restarts.
- [`dux agents tabs move`](#dux-agents-tabs-move): Move a tab among an agent's tabs.

### `dux agents tabs ls`

Also: `list`

List an agent's tabs.

```text
dux agents tabs ls [OPTIONS] <AGENT>
```

| Argument | Description |
|---|---|
| `<AGENT>` | Required. An agent's id or name; a name two agents share is refused with both ids. |

| Flag | Value | Description |
|---|---|---|
| `--format` | `<FORMAT>` | How to print the list: `table` to read, `json` for a script. One of `table`, `json`. Default: `table`. |
| `-q`, `--quiet` |  | Print only what identifies each row, one per line: an id, a name, a path or a link. |

### `dux agents tabs add`

Add a tab to an agent.

```text
dux agents tabs add [OPTIONS] <AGENT>
```

| Argument | Description |
|---|---|
| `<AGENT>` | Required. An agent's id or name; a name two agents share is refused with both ids. |

| Flag | Value | Description |
|---|---|---|
| `--provider` | `<NAME>` | The provider the tab runs (the project's by default). |
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--no-wait` |  | Print the operation id and return without waiting for the change. |
| `--wait-timeout` | `<SECONDS>` | Wait at most this many seconds for the change to finish (at most a day). Not with `--no-wait`. |
| `--dangerously-ignore-connected` |  | Go ahead even though another device is driving the agent or terminal, or lost its connection while driving it. |

### `dux agents tabs rm`

Also: `remove`

Close a tab. A tab already closing, whose program has not exited yet, is force-stopped at once.

```text
dux agents tabs rm [OPTIONS] <AGENT> <TAB>
```

| Argument | Description |
|---|---|
| `<AGENT>` | Required. An agent's id or name; a name two agents share is refused with both ids. |
| `<TAB>` | Required. A tab's id or the label the tab strip shows it under. |

| Flag | Value | Description |
|---|---|---|
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--no-wait` |  | Print the operation id and return without waiting for the change. |
| `--wait-timeout` | `<SECONDS>` | Wait at most this many seconds for the change to finish (at most a day). Not with `--no-wait`. |
| `--dangerously-ignore-connected` |  | Go ahead even though another device is driving the agent or terminal, or lost its connection while driving it. |

### `dux agents tabs set`

Change the provider one tab runs. It takes effect when the tab next starts; a running tab keeps its current provider until then.

```text
dux agents tabs set [OPTIONS] --provider <NAME> <AGENT> <TAB>
```

| Argument | Description |
|---|---|
| `<AGENT>` | Required. An agent's id or name; a name two agents share is refused with both ids. |
| `<TAB>` | Required. A tab's id or the label the tab strip shows it under. |

| Flag | Value | Description |
|---|---|---|
| `--provider` | `<NAME>` | The provider the tab runs. |
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--dangerously-ignore-connected` |  | Go ahead even though another device is driving the agent, or lost its connection while driving it. |

### `dux agents tabs start`

Start a tab.

```text
dux agents tabs start [OPTIONS] <AGENT> <TAB>
```

| Argument | Description |
|---|---|
| `<AGENT>` | Required. An agent's id or name; a name two agents share is refused with both ids. |
| `<TAB>` | Required. A tab's id or the label the tab strip shows it under. |

| Flag | Value | Description |
|---|---|---|
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--no-wait` |  | Print the operation id and return without waiting for the change. |
| `--wait-timeout` | `<SECONDS>` | Wait at most this many seconds for the change to finish (at most a day). Not with `--no-wait`. |
| `--dangerously-ignore-connected` |  | Go ahead even though another device is driving the agent or terminal, or lost its connection while driving it. |

### `dux agents tabs stop`

Stop a tab.

```text
dux agents tabs stop [OPTIONS] <AGENT> <TAB>
```

| Argument | Description |
|---|---|
| `<AGENT>` | Required. An agent's id or name; a name two agents share is refused with both ids. |
| `<TAB>` | Required. A tab's id or the label the tab strip shows it under. |

| Flag | Value | Description |
|---|---|---|
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--no-wait` |  | Print the operation id and return without waiting for the change. |
| `--wait-timeout` | `<SECONDS>` | Wait at most this many seconds for the change to finish (at most a day). Not with `--no-wait`. |
| `--dangerously-ignore-connected` |  | Go ahead even though another device is driving the agent or terminal, or lost its connection while driving it. |

### `dux agents tabs make-first`

Make a tab the agent's first tab: the one that starts and resumes the agent, whose provider becomes the agent's. Nothing restarts.

```text
dux agents tabs make-first [OPTIONS] <AGENT> <TAB>
```

| Argument | Description |
|---|---|
| `<AGENT>` | Required. An agent's id or name; a name two agents share is refused with both ids. |
| `<TAB>` | Required. A tab's id or the label the tab strip shows it under. |

| Flag | Value | Description |
|---|---|---|
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--no-wait` |  | Print the operation id and return without waiting for the change. |
| `--wait-timeout` | `<SECONDS>` | Wait at most this many seconds for the change to finish (at most a day). Not with `--no-wait`. |
| `--dangerously-ignore-connected` |  | Go ahead even though another device is driving the agent or terminal, or lost its connection while driving it. |

### `dux agents tabs move`

Move a tab among an agent's tabs.

```text
dux agents tabs move [OPTIONS] <AGENT> <TAB> <TO>
```

| Argument | Description |
|---|---|
| `<AGENT>` | Required. An agent's id or name; a name two agents share is refused with both ids. |
| `<TAB>` | Required. A tab's id or the label the tab strip shows it under. |
| `<TO>` | Required. Where to: `top`, `bottom`, `up`, `down`, or a position counted from 1. |

| Flag | Value | Description |
|---|---|---|
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--no-wait` |  | Print the operation id and return without waiting for the change. |
| `--wait-timeout` | `<SECONDS>` | Wait at most this many seconds for the change to finish (at most a day). Not with `--no-wait`. |
| `--dangerously-ignore-connected` |  | Go ahead even though another device is driving the agent or terminal, or lost its connection while driving it. |

### `dux agents prs`

An agent's pull requests: the ones dux found on the branches its worktree has been on, and the ones you attached from any repository.

```text
dux agents prs [OPTIONS] <COMMAND>
```

- [`dux agents prs ls`](#dux-agents-prs-ls): List an agent's pull requests in its order, the one its banner shows first, then the hidden ones. Each row's id is the pull request's link, which every other `prs` command accepts.
- [`dux agents prs attach`](#dux-agents-prs-attach): Attach a pull request to an agent, beside the ones it has. It can come from any repository, and stays until you detach it.
- [`dux agents prs detach`](#dux-agents-prs-detach): Detach a pull request you attached. One dux also found on the agent's branches stays in the list, as found.
- [`dux agents prs hide`](#dux-agents-prs-hide): Hide a pull request dux found, until you unhide it. It keeps its place in your own order.
- [`dux agents prs unhide`](#dux-agents-prs-unhide): Show a hidden pull request again, in the place it had.
- [`dux agents prs sort`](#dux-agents-prs-sort): Choose how an agent's pull requests are ordered. Your own order is kept while the order is automatic, so choosing `manual` again brings it back.
- [`dux agents prs move`](#dux-agents-prs-move): Move one of an agent's shown pull requests in its order. A move made while the order is automatic switches to your own order, starting from the order it was in, and replaces any order you had saved.
- [`dux agents prs branches`](#dux-agents-prs-branches): List every branch a project agent's worktree has been on, the one checked out now first and the rest newest first, with the names each had before a rename and its pull requests, then the pull requests that are on none of them: the ones you attached, and any dux found on a branch not listed. Refused for a standalone agent.

### `dux agents prs ls`

Also: `list`

List an agent's pull requests in its order, the one its banner shows first, then the hidden ones. Each row's id is the pull request's link, which every other `prs` command accepts.

```text
dux agents prs ls [OPTIONS] <AGENT>
```

| Argument | Description |
|---|---|
| `<AGENT>` | Required. An agent's id or name; a name two agents share is refused with both ids. |

| Flag | Value | Description |
|---|---|---|
| `--format` | `<FORMAT>` | How to print the list: `table` to read, `json` for a script. One of `table`, `json`. Default: `table`. |
| `-q`, `--quiet` |  | Print only what identifies each row, one per line: an id, a name, a path or a link. |

### `dux agents prs attach`

Attach a pull request to an agent, beside the ones it has. It can come from any repository, and stays until you detach it.

```text
dux agents prs attach [OPTIONS] <AGENT> <REF>
```

| Argument | Description |
|---|---|
| `<AGENT>` | Required. An agent's id or name; a name two agents share is refused with both ids. |
| `<REF>` | Required. The pull request: its link, `owner/repo#123`, or (for a project agent) just `123` or `'#123'`, quoted since a shell reads a word starting with `#` as a comment. A standalone agent has no repository of its own, so a bare number is refused. |

| Flag | Value | Description |
|---|---|---|
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--no-wait` |  | Print the operation id and return without waiting for the change. |
| `--wait-timeout` | `<SECONDS>` | Wait at most this many seconds for the change to finish (at most a day). Not with `--no-wait`. |

### `dux agents prs detach`

Detach a pull request you attached. One dux also found on the agent's branches stays in the list, as found.

```text
dux agents prs detach [OPTIONS] <AGENT> <REF>
```

| Argument | Description |
|---|---|
| `<AGENT>` | Required. An agent's id or name; a name two agents share is refused with both ids. |
| `<REF>` | Required. One of the agent's pull requests: its link, `owner/repo#123`, or just `123` (or `'#123'`, quoted, since a shell reads a word starting with `#` as a comment); a number two of them share is refused with both links. |

| Flag | Value | Description |
|---|---|---|
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--no-wait` |  | Print the operation id and return without waiting for the change. |
| `--wait-timeout` | `<SECONDS>` | Wait at most this many seconds for the change to finish (at most a day). Not with `--no-wait`. |

### `dux agents prs hide`

Hide a pull request dux found, until you unhide it. It keeps its place in your own order.

```text
dux agents prs hide [OPTIONS] <AGENT> <REF>
```

| Argument | Description |
|---|---|
| `<AGENT>` | Required. An agent's id or name; a name two agents share is refused with both ids. |
| `<REF>` | Required. One of the agent's pull requests: its link, `owner/repo#123`, or just `123` (or `'#123'`, quoted, since a shell reads a word starting with `#` as a comment); a number two of them share is refused with both links. |

| Flag | Value | Description |
|---|---|---|
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--no-wait` |  | Print the operation id and return without waiting for the change. |
| `--wait-timeout` | `<SECONDS>` | Wait at most this many seconds for the change to finish (at most a day). Not with `--no-wait`. |

### `dux agents prs unhide`

Show a hidden pull request again, in the place it had.

```text
dux agents prs unhide [OPTIONS] <AGENT> <REF>
```

| Argument | Description |
|---|---|
| `<AGENT>` | Required. An agent's id or name; a name two agents share is refused with both ids. |
| `<REF>` | Required. One of the agent's pull requests: its link, `owner/repo#123`, or just `123` (or `'#123'`, quoted, since a shell reads a word starting with `#` as a comment); a number two of them share is refused with both links. |

| Flag | Value | Description |
|---|---|---|
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--no-wait` |  | Print the operation id and return without waiting for the change. |
| `--wait-timeout` | `<SECONDS>` | Wait at most this many seconds for the change to finish (at most a day). Not with `--no-wait`. |

### `dux agents prs sort`

Choose how an agent's pull requests are ordered. Your own order is kept while the order is automatic, so choosing `manual` again brings it back.

```text
dux agents prs sort [OPTIONS] <AGENT> <MODE>
```

| Argument | Description |
|---|---|
| `<AGENT>` | Required. An agent's id or name; a name two agents share is refused with both ids. |
| `<MODE>` | Required. `auto` (or `automatic`): open, draft, merged, closed, newest first. `manual`: your own order, with pull requests found later after the ones you placed. One of `auto`, `manual`. |

| Flag | Value | Description |
|---|---|---|
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--no-wait` |  | Print the operation id and return without waiting for the change. |
| `--wait-timeout` | `<SECONDS>` | Wait at most this many seconds for the change to finish (at most a day). Not with `--no-wait`. |

### `dux agents prs move`

Move one of an agent's shown pull requests in its order. A move made while the order is automatic switches to your own order, starting from the order it was in, and replaces any order you had saved.

```text
dux agents prs move [OPTIONS] <AGENT> <REF> <TO>
```

| Argument | Description |
|---|---|
| `<AGENT>` | Required. An agent's id or name; a name two agents share is refused with both ids. |
| `<REF>` | Required. One of the agent's pull requests: its link, `owner/repo#123`, or just `123` (or `'#123'`, quoted, since a shell reads a word starting with `#` as a comment); a number two of them share is refused with both links. |
| `<TO>` | Required. Where to: `top`, `up`, `down`, or a position counted from 1. |

| Flag | Value | Description |
|---|---|---|
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--no-wait` |  | Print the operation id and return without waiting for the change. |
| `--wait-timeout` | `<SECONDS>` | Wait at most this many seconds for the change to finish (at most a day). Not with `--no-wait`. |

### `dux agents prs branches`

List every branch a project agent's worktree has been on, the one checked out now first and the rest newest first, with the names each had before a rename and its pull requests, then the pull requests that are on none of them: the ones you attached, and any dux found on a branch not listed. Refused for a standalone agent.

```text
dux agents prs branches [OPTIONS] <AGENT>
```

| Argument | Description |
|---|---|
| `<AGENT>` | Required. An agent's id or name; a name two agents share is refused with both ids. |

| Flag | Value | Description |
|---|---|---|
| `--format` | `<FORMAT>` | How to print the list: `table` to read, `json` for a script. One of `table`, `json`. Default: `table`. |
| `-q`, `--quiet` |  | Print only what identifies each row, one per line: an id, a name, a path or a link. |

### `dux agents move`

Place an agent in the sidebar, among the agents and terminal rows a person sees. It switches the sidebar's sort to your own manual order; a move that changes nothing says so and leaves the sort alone. Positions count every row the sidebar shows, and the agents that are not running count in their group at the bottom even when you have folded it away. `top` and `bottom` go as far as the sidebar can show the agent, so a running agent stays above the ones that are not; `up` and `down` move it one place the sidebar can show, past the next row you see. A position it cannot show the agent at is refused, naming the ones it can.

```text
dux agents move [OPTIONS] <AGENT> <TO>
```

| Argument | Description |
|---|---|
| `<AGENT>` | Required. An agent's id or name; a name two agents share is refused with both ids. |
| `<TO>` | Required. Where to: `top`, `bottom`, `up`, `down`, or a position counted from 1 among every agent and terminal row the sidebar shows. |

| Flag | Value | Description |
|---|---|---|
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--no-wait` |  | Print the operation id and return without waiting for the change. |
| `--wait-timeout` | `<SECONDS>` | Wait at most this many seconds for the change to finish (at most a day). Not with `--no-wait`. |

### `dux agents sort`

Choose how the sidebar sorts the agents and terminal rows it shows.

```text
dux agents sort [OPTIONS] <MODE>
```

| Argument | Description |
|---|---|
| `<MODE>` | Required. The order to sort by: `active` (working and needs-attention rows first), `updated`, `created`, `name` (A to Z), `name_desc` (Z to A), or `manual` (the order you placed the rows in by hand). One of `active`, `updated`, `created`, `name`, `name_desc`, `manual`. |

| Flag | Value | Description |
|---|---|---|
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--no-wait` |  | Print the operation id and return without waiting for the change. |
| `--wait-timeout` | `<SECONDS>` | Wait at most this many seconds for the change to finish (at most a day). Not with `--no-wait`. |

## `dux terminals`

Terminals, project-owned, agent-owned and standalone.

```text
dux terminals [OPTIONS] <COMMAND>
```

- [`dux terminals ls`](#dux-terminals-ls): List terminals.
- [`dux terminals add`](#dux-terminals-add): Open a terminal and print its id last: in an agent's worktree, at a project's root as a new row, as a new tab of a terminal row with `--row`, or a standalone one when none is named.
- [`dux terminals rm`](#dux-terminals-rm): Close a terminal, or with `--row` the whole terminal row it is a tab of. A terminal already closing, whose shell has not exited yet, is force-stopped at once, and so are the tabs of a row already closing.
- [`dux terminals move`](#dux-terminals-move): Place a project or standalone terminal row in the sidebar, among the agents and the other terminal rows. It switches the sidebar's sort to your own manual order; a move that changes nothing says so and leaves the sort alone. Positions count every row the sidebar shows, and the agents that are not running count in their group at the bottom even when you have folded it away. `top` and `bottom` go as far as the sidebar can show the row; `up` and `down` move it one place the sidebar can show, past the next row you see. A position it cannot show the row at is refused, naming the ones it can.

### `dux terminals ls`

Also: `list`

List terminals.

```text
dux terminals ls [OPTIONS]
```

| Flag | Value | Description |
|---|---|---|
| `--format` | `<FORMAT>` | How to print the list: `table` to read, `json` for a script. One of `table`, `json`. Default: `table`. |
| `-q`, `--quiet` |  | Print only what identifies each row, one per line: an id, a name, a path or a link. |

### `dux terminals add`

Open a terminal and print its id last: in an agent's worktree, at a project's root as a new row, as a new tab of a terminal row with `--row`, or a standalone one when none is named.

```text
dux terminals add [OPTIONS]
```

| Flag | Value | Description |
|---|---|---|
| `--agent` | `<AGENT>` | Open it in this agent's worktree. Not with `--project` or `--row`. |
| `--project` | `<PROJECT>` | Open it at this project's root, as a new row. Not with `--row`. |
| `--row` | `<ROW>` | Open it as a new tab of this terminal row: the row's id, or the id or name of a terminal in it. It opens where the row's terminals do. |
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--no-wait` |  | Print the operation id and return without waiting for the change. |
| `--wait-timeout` | `<SECONDS>` | Wait at most this many seconds for the change to finish (at most a day). Not with `--no-wait`. |
| `--dangerously-ignore-connected` |  | Go ahead even though another device is driving the agent or terminal, or lost its connection while driving it. |

### `dux terminals rm`

Also: `remove`

Close a terminal, or with `--row` the whole terminal row it is a tab of. A terminal already closing, whose shell has not exited yet, is force-stopped at once, and so are the tabs of a row already closing.

```text
dux terminals rm [OPTIONS] <TERMINAL>
```

| Argument | Description |
|---|---|
| `<TERMINAL>` | Required. A terminal's id or its name in the list; a name two terminals share is refused with both ids. With `--row`, a terminal row's id works too. |

| Flag | Value | Description |
|---|---|---|
| `--row` |  | Close the whole terminal row, every tab of it, not one terminal. |
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--no-wait` |  | Print the operation id and return without waiting for the change. |
| `--wait-timeout` | `<SECONDS>` | Wait at most this many seconds for the change to finish (at most a day). Not with `--no-wait`. |
| `--dangerously-ignore-connected` |  | Go ahead even though another device is driving the agent or terminal, or lost its connection while driving it. |

### `dux terminals move`

Place a project or standalone terminal row in the sidebar, among the agents and the other terminal rows. It switches the sidebar's sort to your own manual order; a move that changes nothing says so and leaves the sort alone. Positions count every row the sidebar shows, and the agents that are not running count in their group at the bottom even when you have folded it away. `top` and `bottom` go as far as the sidebar can show the row; `up` and `down` move it one place the sidebar can show, past the next row you see. A position it cannot show the row at is refused, naming the ones it can.

```text
dux terminals move [OPTIONS] <TERMINAL> <TO>
```

| Argument | Description |
|---|---|
| `<TERMINAL>` | Required. A terminal's id or the label the terminal list shows it under; a terminal row's id works too, for a row with several tabs. |
| `<TO>` | Required. Where to: `top`, `bottom`, `up`, `down`, or a position counted from 1. |

| Flag | Value | Description |
|---|---|---|
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--no-wait` |  | Print the operation id and return without waiting for the change. |
| `--wait-timeout` | `<SECONDS>` | Wait at most this many seconds for the change to finish (at most a day). Not with `--no-wait`. |

## `dux macros`

Macros from config.toml.

```text
dux macros [OPTIONS] <COMMAND>
```

- [`dux macros ls`](#dux-macros-ls): List the macros.
- [`dux macros show`](#dux-macros-show): Show one macro by name.
- [`dux macros add`](#dux-macros-add): Add a macro, or replace the one with that name.
- [`dux macros rm`](#dux-macros-rm): Remove a macro.

### `dux macros ls`

Also: `list`

List the macros.

```text
dux macros ls [OPTIONS]
```

| Flag | Value | Description |
|---|---|---|
| `--format` | `<FORMAT>` | How to print the list: `table` to read, `json` for a script. One of `table`, `json`. Default: `table`. |
| `-q`, `--quiet` |  | Print only what identifies each row, one per line: an id, a name, a path or a link. |

### `dux macros show`

Show one macro by name.

```text
dux macros show [OPTIONS] <NAME>
```

| Argument | Description |
|---|---|
| `<NAME>` | Required. The macro's name, as `dux macros ls` lists it. |

### `dux macros add`

Add a macro, or replace the one with that name.

```text
dux macros add [OPTIONS] <NAME> <TEXT>
```

| Argument | Description |
|---|---|
| `<NAME>` | Required. The macro's name; an existing macro with this name is replaced. |
| `<TEXT>` | Required. The text the macro types. |

| Flag | Value | Description |
|---|---|---|
| `--surface` | `<SURFACE>` | Where the macro is offered: in agents, terminals, or both. One of `agent`, `terminal`, `both`. Default: `agent`. |
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--no-wait` |  | Print the operation id and return without waiting for the change. |
| `--wait-timeout` | `<SECONDS>` | Wait at most this many seconds for the change to finish (at most a day). Not with `--no-wait`. |

### `dux macros rm`

Also: `remove`

Remove a macro.

```text
dux macros rm [OPTIONS] <NAME>
```

| Argument | Description |
|---|---|
| `<NAME>` | Required. The macro's name, as `dux macros ls` lists it. |

| Flag | Value | Description |
|---|---|---|
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--no-wait` |  | Print the operation id and return without waiting for the change. |
| `--wait-timeout` | `<SECONDS>` | Wait at most this many seconds for the change to finish (at most a day). Not with `--no-wait`. |

## `dux providers`

Providers from config.toml.

```text
dux providers [OPTIONS] <COMMAND>
```

- [`dux providers ls`](#dux-providers-ls): List the providers, built-in and your own.
- [`dux providers show`](#dux-providers-show): Show one provider and the command it runs.
- [`dux providers add`](#dux-providers-add): Add a provider: a program dux runs for agents. Settings not given take their defaults.
- [`dux providers edit`](#dux-providers-edit): Change one or more settings of a provider, built-in ones included; settings not given stay as they are, and `--arg` or `--resume-arg` replaces the whole list it names.
- [`dux providers rename`](#dux-providers-rename): Rename a provider of your own. The default for new agents moves to the new name with it. With dux running, so does every project, agent and tab that uses it; with dux stopped, only the projects in config.toml do, and agents and tabs keep the old name until a running dux changes them.
- [`dux providers rm`](#dux-providers-rm): Remove a provider of your own. With dux running, every project, agent and tab that uses it moves to the default provider for new agents, and a running one keeps it until it restarts; with dux stopped, only the projects in config.toml move, and agents and tabs keep the removed name until a running dux changes them.
- [`dux providers set-default`](#dux-providers-set-default): Make a provider the default for new agents.

### `dux providers ls`

Also: `list`

List the providers, built-in and your own.

```text
dux providers ls [OPTIONS]
```

| Flag | Value | Description |
|---|---|---|
| `--format` | `<FORMAT>` | How to print the list: `table` to read, `json` for a script. One of `table`, `json`. Default: `table`. |
| `-q`, `--quiet` |  | Print only what identifies each row, one per line: an id, a name, a path or a link. |

### `dux providers show`

Show one provider and the command it runs.

```text
dux providers show [OPTIONS] <NAME>
```

| Argument | Description |
|---|---|
| `<NAME>` | Required. The provider's name, as `dux providers ls` lists it. |

### `dux providers add`

Add a provider: a program dux runs for agents. Settings not given take their defaults.

```text
dux providers add [OPTIONS] --command <PROGRAM> <NAME>
```

| Argument | Description |
|---|---|
| `<NAME>` | Required. The new provider's name: ASCII letters, digits, hyphens and underscores. |

| Flag | Value | Description |
|---|---|---|
| `--command` | `<PROGRAM>` | The program dux runs for it, found on PATH or given as a path. |
| `--arg` | `<ARG>` | An argument every launch passes to the program; repeat it for each, in order. |
| `--no-args` |  | Pass the program no arguments. Not with `--arg`. |
| `--resume-arg` | `<ARG>` | An argument added when dux resumes an earlier conversation; repeat it for each, in order. |
| `--no-resume-args` |  | Resume with no added arguments, for a program that cannot resume a conversation. Not with `--resume-arg`. |
| `--resume-wait-timeout` | `<MS>` | How long, in milliseconds, a resumed launch may show nothing before dux stops it and starts a fresh conversation; 0 waits as long as it takes. |
| `--install-hint` | `<TEXT>` | The hint dux shows when the program is not found, such as how to install it. |
| `--no-install-hint` |  | Show no install hint. Not with `--install-hint`. |
| `--forward-scroll` | `<WHEN>` | Whether scrolling in the agent pane goes to the program; auto sends it there when the program asks for the mouse or owns the whole screen. One of `auto`, `always`. |
| `--file-drop-paste` | `<FORMAT>` | How the web UI writes the path of a file dropped or pasted into the program's prompt. One of `bare`, `single_quoted`, `double_quoted`, `backslash_escaped`. |
| `--cli` | `<CLI>` | The CLI the program runs, for a wrapper whose name is not the CLI's: dux asks it for its version and builds the command line itself. auto lets the program's file name decide. One of `auto`, `claude`, `codex`, `opencode`, `copilot`, `grok`, `agy`. |
| `--track-conversations` | `<YES_OR_NO>` | Whether each tab of a CLI dux knows keeps its own conversation; with no, the CLI runs like any other command. One of `yes`, `no`. |
| `--track-status` | `<YES_OR_NO>` | Whether dux shows the status each tab's CLI reports (working, needs you, failed, idle); with no, it keeps the status it works out from the screen. Applies to a tab at its next start. One of `yes`, `no`. |
| `--approval-hook` | `<YES_OR_NO>` | Codex only: whether dux passes Codex its conversation hook, which Codex asks once to approve; yes after a decline makes Codex ask again. One of `yes`, `no`. |
| `--yes` |  | Do not ask for confirmation (required without a terminal). |

### `dux providers edit`

Change one or more settings of a provider, built-in ones included; settings not given stay as they are, and `--arg` or `--resume-arg` replaces the whole list it names.

```text
dux providers edit [OPTIONS] <--command <PROGRAM>|--restore-shipped|--arg <ARG>|--no-args|--resume-arg <ARG>|--no-resume-args|--resume-wait-timeout <MS>|--install-hint <TEXT>|--no-install-hint|--forward-scroll <WHEN>|--file-drop-paste <FORMAT>|--cli <CLI>|--track-conversations <YES_OR_NO>|--track-status <YES_OR_NO>|--approval-hook <YES_OR_NO>> <NAME>
```

| Argument | Description |
|---|---|
| `<NAME>` | Required. The provider's name, as `dux providers ls` lists it. |

| Flag | Value | Description |
|---|---|---|
| `--command` | `<PROGRAM>` | The program dux runs for it, found on PATH or given as a path. |
| `--restore-shipped` |  | Put back every setting of a built-in provider as dux ships it; any other setting given is then applied on top. |
| `--arg` | `<ARG>` | An argument every launch passes to the program; repeat it for each, in order. |
| `--no-args` |  | Pass the program no arguments. Not with `--arg`. |
| `--resume-arg` | `<ARG>` | An argument added when dux resumes an earlier conversation; repeat it for each, in order. |
| `--no-resume-args` |  | Resume with no added arguments, for a program that cannot resume a conversation. Not with `--resume-arg`. |
| `--resume-wait-timeout` | `<MS>` | How long, in milliseconds, a resumed launch may show nothing before dux stops it and starts a fresh conversation; 0 waits as long as it takes. |
| `--install-hint` | `<TEXT>` | The hint dux shows when the program is not found, such as how to install it. |
| `--no-install-hint` |  | Show no install hint. Not with `--install-hint`. |
| `--forward-scroll` | `<WHEN>` | Whether scrolling in the agent pane goes to the program; auto sends it there when the program asks for the mouse or owns the whole screen. One of `auto`, `always`. |
| `--file-drop-paste` | `<FORMAT>` | How the web UI writes the path of a file dropped or pasted into the program's prompt. One of `bare`, `single_quoted`, `double_quoted`, `backslash_escaped`. |
| `--cli` | `<CLI>` | The CLI the program runs, for a wrapper whose name is not the CLI's: dux asks it for its version and builds the command line itself. auto lets the program's file name decide. One of `auto`, `claude`, `codex`, `opencode`, `copilot`, `grok`, `agy`. |
| `--track-conversations` | `<YES_OR_NO>` | Whether each tab of a CLI dux knows keeps its own conversation; with no, the CLI runs like any other command. One of `yes`, `no`. |
| `--track-status` | `<YES_OR_NO>` | Whether dux shows the status each tab's CLI reports (working, needs you, failed, idle); with no, it keeps the status it works out from the screen. Applies to a tab at its next start. One of `yes`, `no`. |
| `--approval-hook` | `<YES_OR_NO>` | Codex only: whether dux passes Codex its conversation hook, which Codex asks once to approve; yes after a decline makes Codex ask again. One of `yes`, `no`. |
| `--yes` |  | Do not ask for confirmation (required without a terminal). |

### `dux providers rename`

Rename a provider of your own. The default for new agents moves to the new name with it. With dux running, so does every project, agent and tab that uses it; with dux stopped, only the projects in config.toml do, and agents and tabs keep the old name until a running dux changes them.

```text
dux providers rename [OPTIONS] <NAME> <NEW_NAME>
```

| Argument | Description |
|---|---|
| `<NAME>` | Required. The provider's name now. |
| `<NEW_NAME>` | Required. Its new name: ASCII letters, digits, hyphens and underscores. |

| Flag | Value | Description |
|---|---|---|
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--dangerously-ignore-connected` |  | Go ahead even though another device is driving an agent that uses the provider, or lost its connection while driving it. |

### `dux providers rm`

Also: `remove`

Remove a provider of your own. With dux running, every project, agent and tab that uses it moves to the default provider for new agents, and a running one keeps it until it restarts; with dux stopped, only the projects in config.toml move, and agents and tabs keep the removed name until a running dux changes them.

```text
dux providers rm [OPTIONS] <NAME>
```

| Argument | Description |
|---|---|
| `<NAME>` | Required. The provider's name, as `dux providers ls` lists it. |

| Flag | Value | Description |
|---|---|---|
| `--default` | `<PROVIDER>` | The provider that becomes the default for new agents. Required when the one removed is the default. |
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--dangerously-ignore-connected` |  | Go ahead even though another device is driving an agent that uses the provider, or lost its connection while driving it. |

### `dux providers set-default`

Make a provider the default for new agents.

```text
dux providers set-default [OPTIONS] <NAME>
```

| Argument | Description |
|---|---|
| `<NAME>` | Required. The provider's name, as `dux providers ls` lists it. |

| Flag | Value | Description |
|---|---|---|
| `--yes` |  | Do not ask for confirmation (required without a terminal). |

## `dux keys`

Keybindings from config.toml.

```text
dux keys [OPTIONS] <COMMAND>
```

- [`dux keys ls`](#dux-keys-ls): List every action the terminal UI binds and the keys it uses, yours or the default.

### `dux keys ls`

Also: `list`

List every action the terminal UI binds and the keys it uses, yours or the default.

```text
dux keys ls [OPTIONS]
```

| Flag | Value | Description |
|---|---|---|
| `--format` | `<FORMAT>` | How to print the list: `table` to read, `json` for a script. One of `table`, `json`. Default: `table`. |
| `-q`, `--quiet` |  | Print only what identifies each row, one per line: an id, a name, a path or a link. |

## `dux themes`

Themes dux can load.

```text
dux themes [OPTIONS] <COMMAND>
```

- [`dux themes ls`](#dux-themes-ls): List the themes dux can load, marking the one ui.theme names.

### `dux themes ls`

Also: `list`

List the themes dux can load, marking the one ui.theme names.

```text
dux themes ls [OPTIONS]
```

| Flag | Value | Description |
|---|---|---|
| `--format` | `<FORMAT>` | How to print the list: `table` to read, `json` for a script. One of `table`, `json`. Default: `table`. |
| `-q`, `--quiet` |  | Print only what identifies each row, one per line: an id, a name, a path or a link. |

## `dux env`

The global environment from config.toml.

```text
dux env [OPTIONS] <COMMAND>
```

- [`dux env ls`](#dux-env-ls): List the variables.
- [`dux env set`](#dux-env-set): Set a variable; the value is asked for, or read from stdin.
- [`dux env rm`](#dux-env-rm): Remove a variable.

### `dux env ls`

Also: `list`

List the variables.

```text
dux env ls [OPTIONS]
```

| Flag | Value | Description |
|---|---|---|
| `--show` |  | Print the values too, which may be secrets. |
| `--format` | `<FORMAT>` | How to print the list: `table` to read, `json` for a script. One of `table`, `json`. Default: `table`. |
| `-q`, `--quiet` |  | Print only what identifies each row, one per line: an id, a name, a path or a link. |

### `dux env set`

Set a variable; the value is asked for, or read from stdin.

```text
dux env set [OPTIONS] <NAME>
```

| Argument | Description |
|---|---|
| `<NAME>` | Required. The variable's name, for example `GITHUB_TOKEN`. |

| Flag | Value | Description |
|---|---|---|
| `--stdin` |  | Read the value from standard input. |
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--no-wait` |  | Print the operation id and return without waiting for the change. |
| `--wait-timeout` | `<SECONDS>` | Wait at most this many seconds for the change to finish (at most a day). Not with `--no-wait`. |

### `dux env rm`

Also: `remove`

Remove a variable.

```text
dux env rm [OPTIONS] <NAME>
```

| Argument | Description |
|---|---|
| `<NAME>` | Required. The variable's name, as `dux env ls` lists it. |

| Flag | Value | Description |
|---|---|---|
| `--yes` |  | Do not ask for confirmation (required without a terminal). |
| `--no-wait` |  | Print the operation id and return without waiting for the change. |
| `--wait-timeout` | `<SECONDS>` | Wait at most this many seconds for the change to finish (at most a day). Not with `--no-wait`. |

## `dux remote`

Saved remote duxes and the sign-ins for them.

```text
dux remote [OPTIONS] <COMMAND>
```

- [`dux remote add`](#dux-remote-add): Save a remote under a name.
- [`dux remote ls`](#dux-remote-ls): List saved remotes.
- [`dux remote rm`](#dux-remote-rm): Forget a saved remote.
- [`dux remote default`](#dux-remote-default): Choose, or with `--unset` clear, the remote used when none is named.
- [`dux remote login`](#dux-remote-login): Sign in to a remote (the selected one when no name is given).
- [`dux remote logout`](#dux-remote-logout): Sign out of a remote (the selected one when no name is given).

### `dux remote add`

Save a remote under a name.

```text
dux remote add [OPTIONS] <NAME> <URL>
```

| Argument | Description |
|---|---|
| `<NAME>` | Required. The name to save the remote under, used with `--remote`. |
| `<URL>` | Required. The address of the remote dux's web UI, for example `https://box.tailnet-name.ts.net`. |

| Flag | Value | Description |
|---|---|---|
| `--insecure` |  | Allow plain http:// to an address that is neither this machine nor a Tailscale address. The password then crosses the network unencrypted, and every login says so. |

### `dux remote ls`

Also: `list`

List saved remotes.

```text
dux remote ls [OPTIONS]
```

| Flag | Value | Description |
|---|---|---|
| `--format` | `<FORMAT>` | How to print the list: `table` to read, `json` for a script. One of `table`, `json`. Default: `table`. |
| `-q`, `--quiet` |  | Print only what identifies each row, one per line: an id, a name, a path or a link. |

### `dux remote rm`

Also: `remove`

Forget a saved remote.

```text
dux remote rm [OPTIONS] <NAME>
```

| Argument | Description |
|---|---|
| `<NAME>` | Required. The saved remote's name, as `dux remote ls` lists it. |

### `dux remote default`

Choose, or with `--unset` clear, the remote used when none is named.

```text
dux remote default [OPTIONS] [NAME]
```

| Argument | Description |
|---|---|
| `<NAME>` | Optional. The saved remote's name, as `dux remote ls` lists it. Needed unless `--unset` is given. |

| Flag | Value | Description |
|---|---|---|
| `--unset` |  | Clear the default remote. Not with a name. |

### `dux remote login`

Sign in to a remote (the selected one when no name is given).

```text
dux remote login [OPTIONS] [NAME]
```

| Argument | Description |
|---|---|
| `<NAME>` | Optional. The saved remote's name (the selected one when left out). |

| Flag | Value | Description |
|---|---|---|
| `--stdin` |  | Read the password from standard input instead of asking for it. |

### `dux remote logout`

Sign out of a remote (the selected one when no name is given).

```text
dux remote logout [OPTIONS] [NAME]
```

| Argument | Description |
|---|---|
| `<NAME>` | Optional. The saved remote's name (the selected one when left out). |

## `dux operations`

Look up a change that was started earlier.

```text
dux operations [OPTIONS] <COMMAND>
```

- [`dux operations show`](#dux-operations-show): Show where a change stands.

### `dux operations show`

Show where a change stands.

```text
dux operations show [OPTIONS] <ID>
```

| Argument | Description |
|---|---|
| `<ID>` | Required. The operation id a change printed when it started. |
