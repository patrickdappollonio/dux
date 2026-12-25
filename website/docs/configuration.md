---
title: Configuration
description: Where the config file lives, how it expands environment variables, and the commands that manage it.
group: Getting started
order: 2
---

The config file is the documentation. Every setting is configurable and has a comment
beside it, so you never have to leave `config.toml` to understand what an option does.

## Where it lives

dux writes a fully annotated `config.toml` the first time it launches:

- **Linux:** `$XDG_CONFIG_HOME/dux/config.toml`, or `~/.config/dux/config.toml` when
  `XDG_CONFIG_HOME` is not set
- **macOS:** `~/.dux/config.toml`

Set the `DUX_HOME` environment variable to keep everything somewhere else. It must be an
absolute path, and it replaces the whole config directory: the config, the session
database, the logs, your themes and your saved remotes all live there. The one folder it
does not move is `reporters/`, which holds the small hooks and plugins dux gives the CLIs
it [tracks](/docs/supported-agents#what-dux-adds-to-a-launch): it stays in
`~/.config/dux` (`~/.dux` on macOS) whatever `DUX_HOME` or `XDG_CONFIG_HOME` say.

The file arrives with a theme chosen, the keybindings written out for you to remap, and
the default providers set up. Open it, read the comments, and change what you like.

The remotes the [command line](/docs/command-line#another-machines-dux) can talk to, and
its sign-ins to them, are kept beside it in `remotes.toml`, readable only by you. They
never go in `config.toml`.

> [!TIP]
> Each provider block carries its own settings, including `web_dragdrop_paste`, which
> decides what a dropped or pasted file's path looks like in that agent's prompt. dux
> ships a measured value for every CLI it knows, so you do not normally set it. See
> [Custom agents and providers](/docs/custom-agents) for the anatomy of a provider block
> and [Dropping and pasting files onto an agent](/docs/dropping-files) for which CLI wants
> which value.

## Managing the config

A handful of subcommands handle the file without you hunting for it:

- `dux config path` prints the absolute path to the active config file.
- `dux config get <setting>` prints one setting's value (`--show` prints one that can
  hold secrets).
- `dux config set <setting> <value>` changes one setting and has a running dux reload it,
  then says whether the reload worked. For a secret, leave the value out to be asked for
  it, or pipe it in with `--stdin`.
- `dux config diff` shows what you have changed from the defaults.
- `dux config regenerate` previews the latest canonical template, so you can see new
  options after an upgrade. Add `--yes` to overwrite the file with it.
- `dux config restore-docs` puts the explanatory comments back into a config that lost
  them, keeping every value exactly as it is.
- `dux config reset` starts you over. Both forms refuse while another dux is running:
  - `dux config reset` removes the config, the log, the server log with its rotated copies
    and your saved remotes. It **keeps your agents and worktrees**. A config kept in a
    dotfiles repository is a link: the reset unlinks it, the file it points at stays, and it
    tells you to remove that file yourself.
  - `dux config reset --all` is the full factory reset: all of that, plus the session
    database, every worktree dux made for an agent it still lists, and every folder dux
    created for a standalone agent that it still has a record of. A worktree or a folder
    you kept when you deleted its agent stays. Of its own records it keeps one, the note
    that you have already seen the welcome screen, so the next start does not greet you as
    a stranger.
    The `reporters/` folder stays too, since conversations you started in dux still use it.
    Browser tabs and saved remotes that knew it treat the reset dux as a different one.
    See the warning below.

Every flag of every `dux config` subcommand is in the
[command line reference](/docs/cli-reference#dux-config).

Hand-edits are preserved across saves: your comments and ordering survive.

`dux config` always works on this machine's file. When the command line has a remote
selected, through `DUX_REMOTE` or a default remote, it refuses rather than let you think
you changed the other machine; `dux --local config …` goes ahead.

> [!CAUTION]
> `dux config regenerate --yes` replaces `config.toml` with fresh defaults and **keeps no
> backup**. Your projects, macros, keybindings and web password go with it. Preview first
> without `--yes`, or use `restore-docs` if all you want is the comments back (it writes a
> backup before it changes anything).

### Reading and changing one setting

A setting is named by its table and key, joined with dots:

```bash
dux config get server.port               # 3890
dux config set server.port 4000
dux config set ui.theme "catppuccin_mocha"
dux config set server.allowed_hosts '["dux.example.com", "box.example.com"]'
dux config set providers.claude.command claude
```

#### What `get` prints

- **What the file says**, or, when the file leaves the setting out, **the value dux
  uses**. A note on stderr says which, so a script capturing the value gets the
  value alone.
- **What dux uses, when that differs from the file.** A log level dux does not know runs
  as `info`, a value past its ceiling runs at the ceiling, and a `0` that means "default"
  runs as the default. `get` prints what dux uses, and the note names what the file says
  and why.
- **A provider without a command** reads as an empty command, and `get` says that provider
  cannot start.
- **A broken file** still works with `get`, which is how you look at the broken part. It
  prints what the file says and names the problem that keeps dux from working out the
  value it would use.
- **Secrets stay hidden.** `get` on `env`, an `env.<NAME>` value or `projects` says whether
  it is set, and prints the value only when you add `--show`.

#### What `set` checks and refuses

`set` checks the value before writing it: a number has to be a number in range, a setting
with a fixed set of values has to be one of them, and a list is written whole as one TOML
array. **Only that one line of the file changes; every comment stays.**

`set` refuses, and writes nothing, when the value would:

- **Add a problem dux would refuse to start with.** A host name where `server.host` needs
  an IP address, or an environment variable name dux does not accept. The message is the
  one a start gives.
- **Be changed by dux when it loads the file.** One it would drop, put back to its default
  or hold at a limit: a terminal font size past its range, a `gh` re-check interval below
  its floor, a theme the terminal UI has no built-in or file for, or a provider changed
  back into a retired stock block dux removes. The refusal names the value dux would use
  instead.
- **Break a rule across `[server.auth]`.** Those settings are checked against the rest of
  the section as the file has it, so a `minimum_password_length` that does not fit your
  own `max_password_bytes` is refused.

Some files are already broken before you start:

- **A section or entry that is broken some other way.** A setting written inside it is
  taken, and `set` says it stays at its default until that problem is fixed.
- **A broken `[server.auth]` section.** `set` still fixes it one setting at a time: a change
  is refused only if it adds a problem, and after each change `set` lists what is still
  wrong, since dux will not start until all of it is fixed.
- **A value of the wrong type** (a word where a number goes). `dux server` uses that
  setting's default and starts; the terminal UI will not start until it is fixed. `get` and
  `set` say so in those words, and `get` says the value in use cannot be worked out until
  then.
- **A file that is not valid TOML at all.** `get` and `set` refuse it and name the line
  that is wrong. Fix that line by hand (or copy back a backup), then carry on.

#### Names and special settings

- **Providers** are named `providers.<name>.<field>`. Changing one field of a built-in
  provider your file does not list writes that provider out in full with your change, so
  it keeps working. A new name adds a provider, starting with its command:
  `set providers.<name>.command` first. `set` refuses anything that would leave a provider
  without a command.
- **Environment variables** are `env.<NAME>`, and their values are treated as secrets,
  since that is where API tokens live. `dux config set env.GITHUB_TOKEN` asks for the value
  without echoing it (or reads it, up to 1 MiB, from a pipe with `--stdin`), never takes it
  as an argument, and reports only that the value was updated.
- **The web password** is `server.auth.password`, a setting with no line of its own: `set`
  asks for it (or reads `--stdin`), checks it against your minimums, and stores only its
  hash. See [the web password](#the-web-password-serverauth).
- **A value that starts with two dashes** goes after `--`, which ends the flags:
  `dux config set server.title -- "--staging--"`. A single dash, as in a negative number,
  needs nothing.
- **A misspelled setting** is refused with the closest real one. The message repeats only
  the part of the name that exists, never what you typed after it, in case that was a value
  typed where a name goes:

  ```text
  server has no setting below it with that name; did you mean server.port? Values are never given in the path.
  ```

- **What `set` cannot write.** `[[projects]]`, `[keys]` and `[macros]` are read with `get`
  but not written with `set`, because each has rules of its own. Edit them in the file, or
  use dux itself. A key whose own name contains a dot cannot be named this way either; edit
  the file for that one.

#### What happens after `set` writes

`set` asks the dux running on this machine to reload its config and waits for the answer.
It then says which of these happened:

- **The reload applied.** The new settings are in force. If a changed setting is only read
  when dux starts or when a server binds, the same message says so and what to restart.
- **The reload was refused or failed.** dux refused the file, or took the reload and could
  not apply it. The change is saved in `config.toml` but not in force, and the message
  gives the reason. The running dux keeps its previous settings. `set` exits
  with status **1**. Fix the file and reload again, or use the reload command in dux.
- **The reload applied, but one step failed.** The new settings are in force, the message
  names the step and says to fix it and reload again, and `set` exits with status **1**.
  The same goes when the change also started, stopped or moved a listener (the background
  web server, the Tailscale address) and that could not be done: `set` waits for the
  listener to answer, and the message names what it refused or why it failed.
- **Something else was in the way.** The running dux was busy with another write to its
  config, so the reload did not run, either when it was asked or, when another reload was
  already running, when its turn came. Nothing is wrong with the file, and dux keeps its
  current settings. `set` prints "The edit is saved in config.toml, but the running dux did
  not reload it because something else was in the way:" followed by dux's reason, and says
  to reload again in a moment. Exit status **3**, the command line's code for a request dux
  refused for now.
- **dux is not running.** Nothing was asked. `set` prints "dux is not running, so the
  change applies the next time it starts." and exits with status **0**.
- **dux is running but could not be asked.** The change is saved, and `set` prints "The
  edit is saved in config.toml, but the running dux was not asked to reload it." followed by
  why (for example that dux is running without a control socket, is still starting, or
  does not answer on it, or that it could not hand the request to its engine). dux keeps its
  current settings until you reload it from the app or restart it. Exit status **0**.
- **It is not known whether dux reloaded.** dux stopped answering after it was asked,
  answered with a server error or with something `set` could not read, or was lost while
  `set` waited for the reload it had accepted. `set` waits up to
  `[cli] wait_timeout_seconds` (10 minutes by default) for the answer. `set` prints "The
  edit is saved in config.toml, but it is not known whether the running dux reloaded it."
  followed by why; when the wait ran out, why names the operation it was following, which
  keeps running and can be looked up later with `dux operations show`. Until that is known,
  the running dux may still be on its current settings. Exit status **6**, the command
  line's code for an outcome that is not known.
- **dux accepted the reload but cannot say how it ends.** dux took the reload but could not
  find the operation record that follows it. `set` prints that the edit is saved and the
  running dux accepted the reload, but that it is not known whether it reloaded, followed by
  dux's own sentence. Exit status **6**.

The running dux also reports how the reload went in its status line, in the web UI's
notifications and in `dux.log`; two `set`s in quick succession are both picked up.

#### Edits made while dux runs

Hand-edits and `set` survive dux's own saves. A save dux makes from its own settings only
writes the settings that changed inside dux since it last read or saved the file, keeping
the comments around them.

- **Your edit stays as you left it** across any number of saves, unless you then change
  that same setting inside dux before it reloads. The same goes for each field of a project.
- **A project you add by hand stays** when dux adds one of its own. A project written
  without an id is given one the first time dux saves.
- **A setting new in this version of dux** is written in with its current value, and so is
  one you deleted from the file, once dux has reloaded it.
- **`[server.auth]` changes only on purpose:** an explicit `set`, a password change, or a
  block after failed logins. Never because dux saved its other settings.

> [!TIP]
> After editing `config.toml` by hand, you can ask a running dux to reload it without
> touching the app: `kill -USR1 <pid>`. The PID is the first line of `dux.lock`, next to the config.

### Factory reset in detail

> [!WARNING]
> A factory reset (`dux config reset --all`) deletes every worktree dux made for an agent it
> still lists and every folder dux created for a standalone agent that it still has a record of, **uncommitted
> work and everything in them included**. It never deletes inside another filesystem
> mounted there: when it reaches a worktree with one, it stops, lists what it already
> removed and names the folder, so unmount that and run the reset again. Its checks are all
> or nothing, but a reset that stops part-way does not put back what it already removed. It
> refuses to run while another dux is running.

Here is what the reset does, in order:

1. **It stops everything dux started** (a startup command's dev server, a job a terminal
   left working, a program a project terminal runs in your own repository), giving each
   the same grace period as a delete before forcing it. That includes everything a
   standalone agent started, wherever it works.
2. **It looks once more.** If anything dux started still runs, or any program of yours is
   working in a folder the reset would delete (one dux never started included), it stops.
   It also stops if dux cannot tell, because it cannot read the database, the list of what
   it started, or the process list, or because an agent's or a project's folder is on a
   drive or network share that does not answer and dux never learned where it leads:
   reconnect it and run the reset again. When it stops, it says why, lists each program and its
   folder, and exits with status 1. Stop what is listed and run it again.
3. **Only then does it delete.**

Some things to know:

- **Nothing is deleted** if the check in step 2 fails: not the config, not the database,
  not a worktree.
- **If a folder cannot be removed** once deleting has begun, a mount inside a worktree
  included, the reset stops there, keeps the database and the config, lists what it removed and what
  failed, and exits with status 1. Fix that and run it again. A folder dux created for a
  standalone agent is the exception: one that cannot be removed is kept with a warning, and
  the reset goes on.
- **A folder you chose for a standalone agent is never removed.** A folder dux created for
  one is removed when dux still has a record of it: its agent's, or a deletion with the
  agent that had not finished. It goes only while it is still the folder dux created (its
  hidden `.dux-agent-folder` file still holds the mark dux wrote there) and no other
  agent's folder or project is in it; otherwise it is kept with a warning saying why, its
  hidden file is removed, and the reset goes on. A folder you kept when you deleted its agent is no longer recorded,
  and stays.
- **A worktree you made is never removed,** even one an agent of dux ran in: the reset
  keeps it, its files and its branch, and names each one that still has an agent among
  what it kept.
- **A worktree no agent works in stays,** whoever made it, one you kept when you deleted
  its agent included: the reset keeps the whole folder of its project inside dux's
  `worktrees/` directory and names one worktree it found there. Move that worktree out with
  `git worktree move` or remove it with `git worktree remove`, then reset again. Its record
  goes with the database, so afterwards dux cannot tell who made it.
- **Branches kept with a left-over folder go too,** when dux created them and they still
  point where they did when the folder was left behind. A branch that existed before its
  agent is kept, as a delete keeps it.
- **The welcome screen stays dismissed.** The reset keeps the record that you have seen it.

### What `dux config diff` shows, and what it holds back

The summary compares your file as written against the built-in defaults, so it reports
what you typed rather than what dux normalizes it into: no clamping of out-of-range
numbers, and no default provider block quietly folded in. A setting added in a new release
turns up in your diff the day it ships; nobody keeps a list of them by hand.

Some things are summarized rather than printed:

- `[env]` reports only `env: changed`. Those values are frequently API tokens, and a
  token in a terminal scrollback is a token you have to rotate.
- `[[projects]]` reports only a count, because projects carry their own `env` and a
  project's index is not a stable name.
- Macros report a count too, since a macro body is arbitrary prose.
- The web UI password's hash reports only `server.auth.password_hash: changed`: anyone who
  has it can try guesses at your password.
- `blocked_addresses` reports only a count, because it is a list of other people's IP
  addresses.

Everything else is shown as `setting: default -> yours`, with long values cut off at 40
characters.

> [!CAUTION]
> The plain summary is safe to paste into a bug report. **`dux config diff --raw` is
> not.** It prints a unified diff of your entire config, including every value in your
> `[env]` table verbatim. Redact it before you share it anywhere.

### Getting the comments back

Ordinary saves preserve comments rather than adding them, so a `config.toml` that never
had any stays bare forever. `dux config restore-docs` fixes that:

```bash
dux config restore-docs        # preview: shows a diff, changes nothing
dux config restore-docs --yes  # apply
```

It is careful with your data:

- Every value survives: projects and their ids, macros with multi-line bodies, provider
  commands and their arguments, and environment values.
- Applying it writes a timestamped backup first and prints where it went.
- Settings dux does not recognize are kept as they are, not quietly deleted, and are
  listed in the output.
- A few sections dux no longer reads are removed, and the removal is reported.
- If the file cannot be parsed, the command refuses and changes nothing rather than
  falling back to defaults, which would throw your settings away.

The preview holds back sensitive values, and `dux config regenerate` previews the same way:

- **Shown by name only, as `(not shown)`:** an `[env]` value, a project's values, the web
  UI's `password_hash` and `blocked_addresses`, a key binding dux cannot read, and anything
  below a setting it does not recognize.
- **Hidden entirely:** comments inside `[env]` and `[projects]`, including one at the end
  of a header line.
- **`--show`** reveals all of that. A plaintext web UI password is never shown, `--show` or
  not.
- **When your file is not valid TOML,** the preview shows none of it, `--show` included,
  and names the line to fix instead.

## The web password (`[server.auth]`)

The web UI's optional password and everything around it. How to set it, who is asked for
it, and what it does and does not protect against are in
[The web password](/docs/web-login); this is the reference.

```bash
dux config set server.auth.password                                 # asks twice, rates it as you type
printf '%s\n' "$PW" | dux config set server.auth.password --stdin   # for scripts
dux config set server.auth.password_hash ""                         # remove the password
```

`server.auth.password` is never taken as an argument, and neither is an `env.<NAME>`
value, where shell history and the process list would keep it.

- **The prompt never echoes** what you type.
- **`--stdin`** drops one trailing line break (the one `printf '%s\n'` or a file's last line
  adds) and refuses to read from a terminal, where what you typed would show.
- **No control characters.** A password cannot contain a line break, a tab or any other
  control character, because a browser's password field cannot type one. A pipe holding one
  more line break (a file ending in a blank line) is refused, and nothing is changed.
- **Only the hash is stored.** What `set` stores is the password's Argon2id hash at
  `password_hash`, and `get` on either key prints that hash.
- **Changing or clearing it signs every browser out.**

> [!NOTE]
> While the file has a password setting where dux does not read it (a
> `minimum-password-length` spelled with dashes, say), setting a password is refused until
> that is fixed: dux cannot tell which minimum you meant.

> [!IMPORTANT]
> dux reads the password only from `[server.auth]`. A `password_hash` anywhere else, or a
> table with a near-miss name such as `[server.auht]` or `[server.Auth]`, stops dux from
> starting (and a running dux keeps its settings on reload) instead of letting it run
> without the password you meant to set. The message names where the key is and where it
> belongs.

| Setting | Default | What it does |
| --- | --- | --- |
| `password_hash` | `""` | The password's Argon2id hash, or empty for no password. Set it with the command above. |
| `require` | `"network"` | Who is asked: `"network"` (everyone but this machine and your tailnet), `"tailnet"` (everyone but this machine) or `"everywhere"`. Use `"everywhere"` behind a reverse proxy. |
| `minimum_password_length` | `12` | The fewest characters a new password may have. |
| `minimum_password_score` | `2` | The lowest strength a new password may have, from 0 (weak) to 4 (excellent). |
| `session_idle_seconds` | `60` | How long a browser stays signed in with nothing happening. An open dux tab counts. At least 1. |
| `cli_token_idle_days` | `30` | Days a command-line sign-in survives unused. The command line keeps its sign-in between commands, so daily use never asks for the password again. A password change signs every one out. At least 1. |
| `max_failed_logins` | `5` | Failed sign-ins one address may make before it is blocked. `0` never blocks (the slow-down still applies). See below. |
| `blocked_addresses` | `[]` | Addresses and CIDR ranges refused outright, password or not. See below. |
| `failed_login_window_seconds` | `900` | How long a failed sign-in counts against its address. |
| `failed_login_delay_seconds` | `1` | The wait after a failed sign-in or a wrong current password, doubling with each further one. This machine waits too. `0` turns it off. |
| `failed_login_max_delay_seconds` | `30` | The longest that wait grows. |
| `max_failed_logins_per_minute` | `30` | Failures from many addresses together before every visitor in the group, including ones that never failed, is told to wait out the minute. `0` turns it off. See below. |
| `disable_no_auth_warning` | `false` | Hides the browser's red no-password banner. Its "Don't show again" button sets this. |
| `cookie_secure` | `"auto"` | Whether the sign-in cookie is marked Secure: `"auto"`, `"always"` or `"never"`. See below. |
| `max_concurrent_password_checks` | `2` | Password checks run at once. Each costs about 19 MiB and some CPU on purpose, so this bounds what a flood of attempts costs. At least 1. |
| `password_check_queue` | `8` | Sign-ins that may wait for a free check; more are told to try again shortly. |
| `max_password_bytes` | `1024` | The longest password accepted, in bytes, from 1 to 65536 and no smaller than `minimum_password_length`. |
| `max_tracked_addresses` | `10000` | Addresses whose failed sign-ins dux remembers at once; the stalest is forgotten first. At least 1. |
| `max_blocked_addresses` | `1000` | How many entries `blocked_addresses` may hold, your own included, before dux stops adding to it. Entries you add yourself are never refused. |

Every one of them applies on a reload, with no restart.

### Blocking and rate limits

Three of those rows need more than a cell.

**`max_failed_logins`** counts failed sign-ins from one address, each within
`failed_login_window_seconds` of the one before. At the limit, dux adds the address to
`blocked_addresses`.

- An IPv6 client on the network is also counted by its /64. When the addresses of one /64
  together reach the limit without any one of them reaching it alone, the whole /64 is added
  as one range.
- That range is never added for this machine's own network, link-local `fe80::` addresses,
  your tailnet or IPv4. Those are counted one address at a time.
- Only an address dux can verify is added: a direct connection, or one through your
  `tailscale serve`. Behind another proxy dux keeps slowing the sign-ins down, and its log
  names the address for you to add by hand.

**`blocked_addresses`** is yours to edit.

- A request matches when any address it names does, forwarding headers included.
- Loopback and this machine's own addresses never match: the part of an entry covering them
  is accepted, warned about and ignored, and the rest of a range still applies.
- dux adds single addresses, or an IPv6 /64 as one range that replaces the addresses of it
  already listed.
- Past `max_blocked_addresses`, a new automatic block holds until dux restarts.

**`max_failed_logins_per_minute`** is counted in separate groups, so a flood from a less
trusted group never slows a more trusted one:

- the addresses dux verified on your network or the internet, together;
- each route of requests dux cannot verify, such as proxies, apart from the verified ones;
- a browser on this machine using one of its own non-loopback addresses.

Your tailnet devices and this machine on `localhost` have no group limit: they are slowed one
address at a time while dux can tell who they are. Otherwise sign-ins on `localhost` share one
count of their own, tailnet devices that connect directly join the count of the addresses dux
verified on your network or the internet, and `tailscale serve` visitors share the forwards' count. Visitors through a `tailscale serve` TCP forward look exactly like this machine
and share its count.

**`cookie_secure`** decides whether the sign-in cookie is marked Secure.

- `"auto"` marks it when dux knows the browser used HTTPS: a `tailscale serve` HTTPS route
  or a Tailscale Funnel.
- `"always"` also tells dux browsers reach it over HTTPS, so the sign-in page drops its
  plain-HTTP warning.

> [!IMPORTANT]
> A mistake in `[server.auth]` is never read as "no password". Any of these stops dux from
> starting, with a message naming the file and the problem, and a reload while it runs
> changes nothing until the file is fixed:
>
> - a misspelled key, or a value of the wrong type;
> - a `password_hash` dux will not use;
> - a password setting written outside `[server.auth]` (`require` directly under `[server]`,
>   a `password-hash` under any spelling, a `[server.authentication]` table);
> - a plaintext `password` anywhere in the file (dux keeps only the hash);
> - a `config.toml` that is not valid TOML at all.

When the section is invalid, `dux config get` and `dux config set` keep working, so you can
inspect and repair it from the command line. When the file is not valid TOML, they refuse
it too; fix the line the error names by hand. `dux config set` itself refuses any value
that would leave the section invalid.

If the file goes missing or empty while dux runs:

- **Deleted:** a reload is refused and the running settings, password included, stay until
  the file is back. `dux config set` refuses to write a fresh file then too, and points you
  at Recover config.
- **Empty** (an editor leaves it so for a moment mid-save): the reload is refused the same
  way. Reload again once the save finishes.
- **Emptied on purpose:** `dux config regenerate --yes` writes a fresh commented config,
  with no password, and a reload then picks it up. It says so when the config it replaces
  had a password.

## Logs (`[logging]`)

```toml
[logging]
level      = "info"    # error, warn, info or debug
path       = ""        # empty means dux.log in the config directory
max_bytes  = 10485760  # rotate once the log reaches 10 MiB; 0 never rotates
keep       = 5         # how many rotated copies to keep
compress   = true      # gzip the rotated copies
```

dux rotates its own log by size, so you do not need logrotate or a cron for it. When the
log is about to pass `max_bytes`:

1. `dux.log` is renamed to `dux.log.1`, and `dux.log.1` to `dux.log.2`, and so on.
2. Anything past `keep` is deleted.
3. A fresh `dux.log` starts.

With `compress = true` the rotated copies are gzipped in the background and named
`dux.log.1.gz`, `dux.log.2.gz` and so on; read one with `zcat` or `gunzip -c`.

- **`keep = 0`** rotates and throws the old log away.
- **`max_bytes = 0`** never rotates at all.
- **Rotation is by size, and only when dux writes a line.** There is no daily or weekly
  schedule, and an idle dux never touches the files.
- **A line is always written whole,** so the file stops just short of `max_bytes`. A single
  line longer than the whole limit is still written and briefly goes over.
- **`keep` above 1000 is clamped,** with a note in the log.
- **A log already far bigger than `max_bytes`** (after an upgrade, say) is rotated on the
  first line dux writes.

The server has a log of its own, `server.log`, with the same rotation settings under
`[server]`: see [the server's own log](/docs/server-mode#the-servers-own-log).

About `path`:

- If it points at a symlink, dux follows it once at startup: the live log and its rotated
  copies all live beside the file the link points at, and the link itself is left alone.
- It may not point at a file dux keeps for itself: `config.toml`, the sessions database
  (with its `-wal` and `-shm` files), `dux.lock`, `remotes.toml`, the control socket or
  the server's own log, however the path reaches it. dux refuses to start, and a reload is refused, naming the
  setting.

> [!TIP]
> `tail -F ~/.config/dux/dux.log` (note the capital F) follows the log across a
> rotation. Plain `tail -f` keeps watching the rotated copy and goes quiet.

| Key | When it takes effect |
|---|---|
| `level` | On a config reload. Turn `debug` on while something is misbehaving and back off again without restarting. |
| `path` | At startup only. The log file is opened once, so a new path needs a restart. |
| `max_bytes`, `keep`, `compress` | On a config reload, applied at the next line dux writes. |

## How long a command waits (`[cli]`)

```toml
[cli]
wait_timeout_seconds = 600  # 10 minutes
```

A change made from the `dux` command line waits until it has finished before the
command ends. `wait_timeout_seconds` is how long it waits. Past that, the command stops
waiting and says the outcome is unknown, naming the change's id so
`dux operations show <id>` can look it up later. The change itself keeps running either way.

- `--wait-timeout <seconds>` sets a different wait for one command.
- `--no-wait` returns at once with the id.
- **A wait lasts at most a day** (86400 seconds); a longer value waits a day.
- **Only the command line on this machine** reads this setting, the next time it runs.
- **When `config.toml` cannot be read,** it waits the usual 10 minutes.

## How long a clone may go quiet (`[git]`)

```toml
[git]
clone_stall_seconds = 300  # 5 minutes
```

When dux [clones a repository](/docs/creating-agents#cloning-a-repository) for a new
project, there is no limit on how long
the whole clone takes: a big repository is slow, not stuck. What dux watches
instead is git's progress. A clone that prints nothing for `clone_stall_seconds`
is stopped, and the message says so. Raise it for a remote that takes a long time
to start sending. Values below 1 count as 1. It takes effect for the next clone.

## How long a push or a fetch may take (`[git]`)

```toml
[git]
network_timeout_seconds = 600  # 10 minutes
```

A push, a pull's fetch, a pull request fetch and an `ls-remote` that dux runs for you
are stopped once they have run for `network_timeout_seconds` in all, and the message
says so. None of them can ask for anything on a terminal, so this catches a remote or a
credential helper that stopped answering.

- **Set it to `0` for no limit**, for a long pre-push hook or a large Git LFS upload.
- **It takes effect for the next command.**

## Which git work may open your password program

A password program you configured in `GIT_ASKPASS`, `SSH_ASKPASS` or `core.askPass`
(KDE's `ksshaskpass`, for example) may open for git work you start: a clone, a push, a
pull, and, behind a new agent, the pull before creating it (with its check that `origin`
has the project's base branch) and the pull request fetches.

dux does not run it for git work it does by itself: the fetch behind the
[base branch list](/docs/creating-agents#how-the-list-works), and, after a clone, asking
the remote for its default branch when the clone did not record one. That work signs in
only through what answers without asking you:

- **Over ssh:** an ssh agent holding a key the server accepts (load it with `ssh-add`),
  and a host ssh already knows.
- **Over https:** a credential helper that stores your credential, such as your system
  keychain, git's `store` helper, or `gh auth setup-git` for GitHub.

When `origin` does not let the base branch list's fetch in, the list says why in git's or
ssh's own words, and what would let git sign in without asking. Other programs can still
ask while that work runs: an ssh agent that confirms each use of a key, gpg-agent's
pinentry, a keyring that needs unlocking, a credential helper that asks by itself, or an
ssh command of your own.

> [!IMPORTANT]
> A script you named as your password program that hands git a stored token without
> asking is not used for the base branch list's fetch. Hand the token to git through a
> credential helper instead, which every git command dux runs uses.

> [!WARNING]
> When the list says the key `origin`'s host presented is not the one ssh has on record,
> someone may be intercepting the connection. Do not replace the recorded key until
> whoever runs the server confirms the change.

## Pane layout (`[ui]`)

The terminal UI opens with these defaults, and dragging a divider writes the new
value back to `config.toml`:

```toml
[ui]
left_width_pct = 20  # the left pane's initial width
right_width_pct = 23  # the right (files and diff) pane's initial width
terminal_dock_pct = 50  # the share of the center pane an agent's terminal dock takes
empty_project_separator_min_projects = 5  # 0 never separates them
staged_pane_height_pct = 50  # the share of the right pane the staged and commit sections take
commit_pane_height_pct = 40  # the share of the staged section the commit message input takes
```

- `left_width_pct` and `right_width_pct` are percentages of the terminal's width. A
  drag keeps the left pane between 14 and 38 and the right pane between 14 and 50,
  and the center pane always keeps at least 20%.
- `terminal_dock_pct` is a percentage of the center pane's height, and a drag stops
  at 10-80. Drag it to an edge to show the agent or its terminal alone.
- `staged_pane_height_pct` and `commit_pane_height_pct` are percentages of the right
  pane and of its staged section, and a drag stops both at 10-80. The rest of the
  right pane goes to the unstaged changes list, and the rest of the staged section
  goes to the staged changes list.
- `empty_project_separator_min_projects` is the project count at which projects with
  no agents move below a **Projects with no agents** divider. `0` never adds it.

The web UI keeps its own split in each browser, so these values do not move it.

## How long messages stay (`[ui]`)

```toml
[ui]
status_clear_seconds = 6
```

Messages about what dux just did clear themselves, and `status_clear_seconds` is the
window they are timed by:

- **A success or a note** stays for one window.
- **A warning** stays three times as long.
- **An error** stays until the next message in the terminal UI, and four times the window
  on the web.
- **A spinner** stays until its work finishes.
- **`0`** turns auto-clearing off.

In the terminal UI, messages take turns on the status line, and each one gets its full
window once it is on screen. While a message is clearing itself, the right end of
the line counts down the seconds it has left (`5s`, `4s`, …).

Done reading early? Run **`clear-status-line`** from the command palette to take the message
on screen down, and the next one waiting gets its turn. On a spinner it only hides the
spinner: the work keeps going, and its result still shows up when it lands.

The web shows the same messages as toasts with their own close button; see
[Messages](/docs/web-workspace#messages).

## How often the web shows hints (`[ui]`)

```toml
[ui]
hint_toast_limit = 12
```

Some web toasts only teach you a gesture, such as holding a key while you drag to select
text in a terminal whose program uses the mouse. Each of those hints shows at most once per
page load and at most `hint_toast_limit` times in all, and then never again. dux keeps the
count itself, so reloading, opening another browser or picking up your phone does not start
it over. The hint about dragging the theater pill's grip shows only once.

- **`0`** never shows a hint.
- **Show hints again**, under **Attention and messages** in the web's **Preferences…**,
  starts every count over.

Messages that report what happened, or an error, are not hints: they always show.

## How much dux asks GitHub about earlier branches (`[ui]`)

```toml
[ui]
pr_history_branches_per_cycle = 8
pr_settled_recheck_seconds = 43200
```

dux keeps track of the pull requests of every branch an agent's worktree has been on, not
just the one it is on now. The branch it is on now is asked about on every pull-request
poll; the earlier ones take turns:

- **`pr_history_branches_per_cycle`** is how many earlier branches each poll asks about,
  least recently asked first, so every one comes round again within a few polls. The
  project's leading branch (the branch new agents start from) is never one of them. `0`
  asks about the current branch alone, and anything above `50` is held to `50`.
- **`pr_settled_recheck_seconds`** is how long an earlier branch whose pull requests are
  all merged, and a closed pull request or an earlier branch of an agent whose process
  exited, wait before they are asked about again. The default is 12 hours; the value is held to between 30 seconds
  and 604800 seconds (7 days).

A pull request dux has found stays on the agent until you hide or detach it: a branch
nobody pushes to any more never takes its pull request away. How often the poll itself
runs is set by `pr_poll_interval_seconds`; see
[How PR status stays fresh](/docs/creating-agents#how-pr-status-stays-fresh).

## Environment variables and portable paths

Project paths understand `$HOME`, `${HOME}`, and `~`, and environment values expand
`$VAR` and `${VAR}` from your shell:

```toml
[[projects]]
id   = "a4f3..."
path = "$HOME/projects/web-app"
name = "web-app"
env  = { EDITOR = "true", API_KEY = "${FOO_KEY}" }
```

> [!TIP]
> The file holds portable intent (projects, providers, themes, keybindings) rather than
> runtime state, so it is **safe to commit to git**. Drop it in your dotfiles and it
> travels between machines without leaking your username or your secrets.

### Keeping secrets out of `[env]`

Anything you type literally into `[env]`, or a project's `env`, is exactly that: a
literal. It sits in `config.toml` on disk, it shows up in `dux config diff --raw`, and it
travels with the file into your dotfiles repo. Two ways to avoid that:

**Write nothing at all.** An agent's CLI inherits the variables `[agent_environment]`
allows (see [Which variables an agent inherits](#which-variables-an-agent-inherits)), and
a companion terminal inherits all of dux's own environment. If `ANTHROPIC_API_KEY` comes
out of your shell profile or a secrets agent, a Claude agent finds it without `[env]`
mentioning it. Use `[env]` for what dux has to add or override.

**When you do need an entry, reference the variable instead of pasting the value.**

```toml
[env]
API_KEY = "${FOO_KEY}"   # resolved from the environment dux itself was launched in
```

How the lookup works:

- The lookup happens in dux's environment, not the agent's shell, so the variable must be
  exported *before* dux starts. Launch dux from a shell where it is set, or from a
  wrapper that sources your secrets first.
- If the variable is not set, dux does not fail and does not blank the value. It leaves
  the text alone, and the agent receives the literal string `${FOO_KEY}`. When a tool
  complains about a nonsense credential, check this first.
- `~` is not expanded in an env *value*. Tilde works in a project `path`; for a
  home-relative env value, write `$HOME/...`.

> [!WARNING]
> None of this is encryption. It keeps the secret out of the file, which is the part that
> gets committed, pasted into issues and synced between machines. The value still reaches
> every agent and terminal dux spawns, and dux is a trusted-access tool with no per-user
> isolation.

## Which variables an agent inherits

An agent's CLI does not receive everything dux was started with. A new install gives it
the basics, its own variables, and the connection and desktop groups, and nothing else
unless you list it:

```toml
[agent_environment]
cli_variables = true   # the launched CLI's own variables
connection = true      # proxy, certificate and SSH agent variables
desktop = true         # display and session bus variables
passthrough = []       # names, or beginnings such as "AWS_*"; "*" passes everything
```

- The basics always pass: `PATH`, `HOME`, `USER`, `LOGNAME`, `SHELL`, `PWD`, `TMPDIR`,
  `LANG`, `LANGUAGE`, `LC_*`, `TZ`, `TERM`, `COLORTERM`, `XDG_*`, the variables that
  identify your terminal, and `DUX_HOME`.
- `cli_variables` passes the variables of the CLI being launched, and only that CLI's:
  `ANTHROPIC_*` and `CLAUDE_*` for Claude, `OPENAI_*` and `CODEX_*` for Codex,
  `OPENCODE_*` for OpenCode, `COPILOT_*`, `GH_TOKEN`, `GITHUB_TOKEN` and `GH_HOST` for
  Copilot, `GROK_*` and `XAI_*` for Grok, and `AGY_*`, `ANTIGRAVITY_*` and `GEMINI_*` for
  Antigravity. A command dux does not recognise gets none of them. OpenCode can use other
  companies' keys; name those in `passthrough`.
- `connection` passes `SSH_AUTH_SOCK`, `SSH_AGENT_PID`, the proxy variables
  (`HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, `NO_PROXY` and their lower-case forms),
  `SSL_CERT_FILE`, `SSL_CERT_DIR`, `NODE_EXTRA_CA_CERTS`, `REQUESTS_CA_BUNDLE`,
  `CURL_CA_BUNDLE` and `GIT_SSL_CAINFO`.
- `desktop` passes `DISPLAY`, `WAYLAND_DISPLAY`, `XAUTHORITY`, `DBUS_*`, `BROWSER` and
  `__CF*`.
- A variable you set in `[env]`, or in a project's `env`, always reaches the agent, even
  one such as `GH_TOKEN = "${GH_TOKEN}"` that the groups would hold back.
- Companion terminals and startup commands run your login shell and keep getting
  everything.

A config file written before this table existed gets it the next time the terminal UI
reads the file, with `passthrough = ["*"]`, so nothing changes until you shorten the list
to `[]` or to the names you want. `dux server` and a file the terminal UI cannot write,
such as one your dotfiles manager keeps read-only, pass everything without the table;
the terminal UI then logs a warning that it could not add it.

dux never shows a value, only names. The shell's own `_`, `SHLVL` and `OLDPWD` are held
back without being named. dux writes the names it held back from a launch to
`dux.log`, and shows them for a running agent in the terminal UI with the
`show-held-back-variables` palette command, in the web UI from the agent menu's
**Held-back variables…**, and on the command line in the `held_back_variables` line of
`dux agents show`.

## Keybindings

Every keybinding dux uses is configurable under `[keys]`, and the in-app help overlay is
the authoritative reference for what is currently bound. Bindings are arrays, so an
action can answer to more than one key:

```toml
[keys]
quit         = ["q", "ctrl-c"]
open_palette = ["ctrl-p"]
```

Modifier and control-key parsing is case-insensitive: `Ctrl-g`, `ctrl-g`, and `CTRL-g` all
mean the same thing. Letter keys are lowercased, so bind an uppercase letter as its
shifted form, such as `shift-p`.

Two actions bound to one key in the same place stop dux from starting, and the message
names both. The exception is an action that gained its default key after your `[keys]`
was written, such as `cycle_terminal_layout` (the terminal UI's layout key): when your file already gives that key to another action, the newer action starts
unbound instead, and the terminal UI's status line says so at startup and how to bind it.
A pane action given a key that a global action already holds is not refused,
because global keys are answered first: dux starts, the pane action never runs on that
key, and `dux.log` gets a warning naming both actions.

> [!IMPORTANT]
> While you type into an agent in the windowed pane, any chord bound here belongs to dux
> and never reaches the agent. Rebinding dux's side is how you free a chord the agent
> needs. The `input-debugging` palette command shows what dux receives for each keypress:
> the key and the bytes your terminal sent for it, so two chords that arrive alike show
> alike.
> Full story in [Introduction](/docs/introduction#the-three-panes).

A classic terminal sends some chords as the same bytes as others: `ctrl-shift-l` arrives as
`ctrl-l`, and `ctrl-i` as Tab. Bindings on such chords can be told apart only with extended
keys on, which the terminal UI asks your terminal for by default; see
[Extended keys in the terminal UI](/docs/terminal-capabilities#extended-keys-in-the-terminal-ui).

Tab is the exception, because it moves between panes rather than typing. Set
`tab_reaches_agent = true` under `[ui]` to send Tab and Shift-Tab to the agent in the
windowed pane instead, and to an agent's docked terminal while you type into it;
the other keys bound to `focus_next` and `focus_prev` move between panes whichever way it
is set, and the help overlay shows which they are.

The terminal UI's command palette reaches most actions by name, so you do not have to
memorize hotkeys, and it is the fastest way to discover what dux can do.

The palette matches on names and descriptions. Exact phrase matches lead the list, and
anything that matched only loosely follows them, so a half-remembered phrase still finds
the command.

![The command palette with new tab typed and new-agent-tab as the first result.](/screens/tui-palette-matches.png)

## Per-project startup commands

A project's `startup_command` runs setup for you when an agent's worktree is created:

```toml
[[projects]]
id   = "a4f3..."
path = "$HOME/projects/web-app"
name = "web-app"
startup_command = """
npm install
ln -sfn "$DUX_PROJECT_PATH/.env.local" .env
"""
```

The shell that runs it is itself configurable under `[startup_command_terminal]`. For the
full treatment (per-project and global `env`, the `DUX_*` variables dux injects, and the
startup shell), see
[Startup commands & environment variables](/docs/startup-commands).

## Naming a web instance (title + favicon)

Running several dux servers? Two web-only settings under `[server]` tell their browser
tabs apart:

```toml
[server]
title   = "dux (prod)"   # the browser tab title and the in-app wordmark
favicon = "blue"         # recolors the duck favicon for this instance
```

`title` drives both the browser tab title and the brand wordmark. The tab title names where
the tab is first and ends with the instance name, so `fix-login — dux (prod)` for an agent's first tab and
`main.rs · fix-login · Editor — dux (prod)` for a file in the editor, with a `●` in front of
the file name while it has unsaved changes. The most specific part leads because browsers cut
long tab titles off at the end. `favicon` is empty by
default (the original yellow duck); set it to one of the curated tints: `violet`, `blue`,
`sky`, `cyan`, `teal`, `green`, `amber`, `orange`, `red`, `pink`, or `rose`.

Both are also in the web UI's cog menu under **Preferences…**. The change is written to
`[server]` in `config.toml` and applies to every open tab immediately.

## Where dropped and pasted files go (`[ui]`)

Three web-only settings under `[ui]` decide what happens to a file you drop or paste onto
an **agent** pane:

```toml
[ui]
upload_directory         = ".dux/uploads"  # relative to the agent's worktree
upload_write_gitignore   = true            # hide the uploads from git
upload_pasted_text_chars = 4000            # longer pastes become a .txt file
```

`upload_directory` is where the file is saved, relative to that agent's worktree, created
the first time you drop something. It lives inside the worktree so the agent CLI can read
it, since several refuse to read outside their workspace, and so deleting the agent takes
the uploads with it.

> [!IMPORTANT]
> `upload_directory` must be a relative path with no `..` in it. An absolute, traversing,
> empty or otherwise unusable value (control characters, or longer than the system's path
> limit) falls back to `.dux/uploads` and says so once in `dux.log`.

`upload_write_gitignore` keeps a `.gitignore` containing a single `*` in that folder,
which ignores everything in it including itself, so your screenshots never turn up as
untracked files. dux rewrites it on every upload, so the file comes back if you delete it
or if the folder was created while the setting was off. Set it to `false` if you intend
to commit what you drop or paste.

dux never edits a `.gitignore` you already have there,
and never writes to `.git/info/exclude`, which in a linked worktree would change what git
ignores in every other worktree at once.

`upload_pasted_text_chars` is the point at which text you PASTE into an agent stops being
typed at the prompt and becomes a document: dux saves it as a `.txt` file in the folder
above and pastes that file's path, which costs the agent's context window far less than a
wall of text.

The default of 4000 is about a long page of prose, chosen so ordinary instructions still
arrive as text while a log or a diff becomes a file. It counts
CHARACTERS, so a paste in Japanese is measured the way an English one is.

Set it to `0` to always paste text as text, or press `Ctrl+Shift+v` (`Cmd+Shift+v` on a
Mac) to bypass it for one paste. Values between 1 and 199, or above 100000, are clamped
with one warning in `dux.log`.

Dropping or pasting onto a **terminal** is unaffected by all three. That always lands in
the folder the terminal is actually in, and a terminal never turns a paste into a file.

`upload_write_gitignore` and `upload_pasted_text_chars` are rows in the web UI's
**Preferences** dialog, as *Hide dropped and pasted files from git* and *Save long pastes
as a file*. `upload_directory` is not, because it is a path: set it in the file or with `dux config set`. The full story is in
[Dropping and pasting files onto an agent](/docs/dropping-files).

## Editing settings from the web

The **Preferences…** dialog holds every web-adjustable setting, a curated set of
`[server]`, `[ui]`, `[capabilities]` and `[defaults]` preferences, filed by topic in a list
down its side:

- **Appearance**: the instance name and favicon above, the Changes pane default, the
  terminal font and its size, the always-show-tab-strip preference (which covers an agent's
  tab strip and its terminal dock's strip together), whether finished pull requests are
  hidden, and the PR banner position.
- **Typing and touch**: copy-on-select, whether a mouse drag selects text while the program
  in the terminal uses the mouse, the touch compose bar and terminal keys, whether
  dropped and pasted files stay hidden from git or long pastes become a file, and clickable
  hyperlinks.
- **Attention and messages**: desktop notifications, status-message auto-clear, how often
  hint toasts show (with **Show hints again**), and the attention indicator, its grace
  period and the terminal bell, which counts for a CLI that reports no status.
- **New agents and startup**: reopening agents on startup, GitHub integration, whether new
  agents start with a random pet name, the welcome and what's-new screens, and the default
  provider.
- **Sign-in and network**: the web password, and whether dux binds your Tailscale address.
- **Terminal app**: whether Tab reaches the agent, Nerd Font icons, and extended keys.

Each row says on a small line where it applies: **Web**, **Web and terminal app**,
**Terminal app**, or, for the password, **Every browser**. Every setting is saved to
`config.toml`, so a **Web** setting applies in every browser, not just this one. On a phone the topics come first,
and tapping one opens its settings; Back takes you back to the topics.

Every change you make, resets included, waits for **Save**. A row you changed says
**Not saved yet** and what its saved value is, with a button that puts the saved value back,
so one change can be undone without dropping the rest. If the saved value moves while your
change waits (another browser or the terminal app saved it), the row says what it is now.
The footer counts what is not saved yet, **Cancel** drops it all, and closing the dialog with
changes still pending asks before throwing them away. The browser's Back cannot stop to ask,
so it closes the dialog and keeps your changes: a toast offers **Restore**, which reopens
Preferences on the topic they are in. Typed passwords are the one thing never kept. If part of
a save is refused, the dialog stays open, says which settings were saved and which were not,
and the next **Save** sends only those still unsaved.

A setting that differs from what dux ships with carries a dot and its own reset button, and
its small line names the default. **Changed from default**, at the top of the side list,
gathers every such setting in one place, with a reset button that says how many it puts back
and puts them all back after you confirm. Like any other change, a reset only writes `config.toml` when you save, and a
setting you reset stays in that list, with the button that puts it back, until you leave it.

Lost in there? Type in **Search settings** at the top and every topic is searched at once,
for rows holding every word you typed in a setting's name, description, choices, config key
or topic, so `server.tailscale` finds its row too. Each match shows its config key and its topic,
with each hit highlighted. Escape clears the search first and closes the dialog on the second
press; anything you changed in a row the search hid is still saved, and if a new password is
refused, the dialog brings the password row back on screen so you can see why.

**Edit agent providers…** and **Open config.toml…** at the bottom of the side list open the
providers dialog and the raw config file editor. Both wait until nothing is unsaved, because
leaving Preferences drops unsaved edits and `config.toml` does not have them yet.

Saving the Tailscale row also moves the listener that is serving right now, and the row
tells you what happened to it. Choosing **No** from a browser
reached over your tailnet closes that tab's own connection, which the row says before
you pick it. See [Changing the mode while dux is serving](/docs/tailscale#changing-the-mode-while-dux-is-serving).

Each row shows its documented default and, where `0` means something special like "never
auto-clear", that meaning too. Values are validated and clamped on save, and every
connected browser refreshes once it is written.

The eight timing settings that decide how a browser rides out a bad network
(`replay_wait_seconds`, `reconnect_backoff_cap_seconds`, `reconnect_attempts`,
`reconnect_attempt_timeout_seconds`, `changes_request_timeout_seconds`,
`new_agent_request_timeout_seconds`, `heartbeat_seconds` and
`heartbeat_deadline_seconds`) are not in this panel either. They live under `[server]` in
the config file, documented inline with everything else, and a config reload applies them
to every open tab. See
[the `[server]` config keys](/docs/server-mode#the-server-config-keys) for what each one
does and its default.

Most settings that only affect the terminal UI, such as its theme or the diff viewer's tab
width and line numbers, are not in this panel. Provider commands have their own
**Edit agent providers…** dialog; keybindings and project identity stay in the raw config
file or their own dialogs. Use the cog menu's **Configuration → Edit config file…** for
anything not covered.
