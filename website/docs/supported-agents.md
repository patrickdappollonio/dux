---
title: Supported agents
description: The six agents dux ships wired in, what each one can and cannot do inside dux, and how to add any other CLI.
group: Getting started
order: 1.5
---

dux runs an agent the way you would in a terminal: it starts the CLI in your agent's
working copy and shows you its screen. Six agents come wired in, with a provider entry
each in `config.toml`, and `claude` is the default for new agents until you pick another.

> [!TIP]
> dux works with any agent. If a CLI runs in a terminal, dux can run it: add a
> `[providers.<name>]` block with its `command` to `config.toml` and it shows up in the
> place dux lets you pick a provider, like the six below. You write no adapter and no
> plugin. See
> [Custom CLI agents](/docs/custom-agents).

## What every agent gets

The same treatment, whichever CLI is behind the agent:

- Its own git worktree and branch, or a folder you already have for a standalone agent.
- The mouse wheel forwarded to it whenever it asks for the mouse, and page keys when it
  takes over the whole screen.
- Files dropped or pasted onto its pane land in the worktree and the path is typed for it.
- Its status in the sidebar, the tab strips and the browser tab: Working, Needs you,
  Failed or Idle, as the CLI reports it, with nothing for you to set. A CLI that reports
  nothing is judged by its screen. [Attention indicators](/docs/attention-indicators) has
  the states, which versions report, and the few gaps.
- Several tabs in one worktree, each its own provider session. A tab of the six CLIs
  below keeps its own conversation; [agent tabs](/docs/agent-tabs#how-resume-works) says
  how any other command resumes.
- A clean start: the variables a CLI sets for the programs it runs, such as
  `CLAUDE_CODE_SESSION_ID` or `CODEX_THREAD_ID`, are not passed on, so an agent you start
  from inside another agent's tab does not take that agent's conversation for its own. A
  variable you set in `[env]` still reaches the CLI.
- Its own variables and the basics, not everything dux was started with: on a new install
  an agent gets the basics, the variables of the CLI it runs (such as `ANTHROPIC_*` for
  Claude), the connection and desktop groups, and the names you list in `passthrough`.
  [Which variables an agent inherits](/docs/configuration#which-variables-an-agent-inherits)
  has the groups and how to see what was held back.

Where the agents differ is in resuming, in what each one says about its own status, and
in how they read a pasted path. That is what the table and notes below cover.

| Agent | Command | Resumes its conversation |
|---|---|---|
| Claude Code | `claude` | Yes, each tab its own |
| Codex | `codex` | Yes, each tab its own |
| OpenCode | `opencode` | Yes, each tab its own |
| Copilot | `copilot` | Yes, each tab its own |
| Grok | `grok` | Yes, each tab its own |
| Antigravity | `agy` | Yes, each tab its own |

When an agent's CLI is missing, dux says so and prints its install line for you:

- **Claude Code:** `curl -fsSL https://claude.ai/install.sh | bash`
- **Codex:** `brew install --cask codex`
- **OpenCode:** `curl -fsSL https://opencode.ai/install | bash`
- **Copilot:** `curl -fsSL https://gh.io/copilot-install | bash`
- **Grok:** `curl -fsSL https://x.ai/cli/install.sh | bash`

Antigravity ships with no install line, so a missing `agy` is flagged without one.

## How dux tells which CLI it is

dux knows these six CLIs and builds their command lines itself. It goes by the file name
of the provider's `command` as you wrote it: `claude`, `codex`, `opencode`, `copilot`,
`grok` or `agy`, plus `cursor-agent` and `agent-host`, the names Grok also installs
itself under. For a command with one of those names, dux runs it with `--version`, again
after the file changes, and believes the answer, so a `copilot` that is really something
else is not mistaken for Copilot. The CLI gets the same variables
then as when it runs as an agent, your global `[env]` included, though not a project's
own. A command with any other name is never run to find out: it simply runs as configured.

For a wrapper script with another name, set `cli = "claude"` (or the CLI it wraps) in its
provider block, and dux asks the wrapper instead. `track_conversations = false` turns all
of this off for one provider, which then runs like any other command. `track_status = false`
leaves that provider's status to its screen; see
[where each CLI's status comes from](/docs/attention-indicators#where-each-clis-status-comes-from).

Each tab keeps its own conversation from these versions on:

| CLI | First version |
|---|---|
| Claude Code | 2.1.348 |
| Codex | 0.177.4 |
| OpenCode | 2.4.4 |
| Copilot | 1.0.127 |
| Grok | 2.0.21 |
| Antigravity | 1.5.31 |

An older version runs the way any other command does, and the provider carries a note
naming the version it needs, the same place a missing command is flagged.

## What a tab of these CLIs does

- **Its own conversation:** each tab reopens the conversation it had, not just the
  folder's latest one, and follows you when you switch conversations inside the CLI,
  within the limits each CLI's section below names.
- **One tab per conversation:** a conversation open in one tab cannot be opened in a
  second one. That tab's card names the agent whose tab has it, offers **Go to that tab**,
  and starts nothing.
- **When a conversation does not open:** the tab keeps it and starts nothing by itself.
  Its card shows the CLI's own words with **Try again** and **Start a new conversation**;
  [agent tabs](/docs/agent-tabs#when-a-tabs-own-conversation-does-not-open) has the rest.
- **Arguments that turn it off:** arguments in the provider's `args` that choose a
  conversation themselves, or run the CLI without a screen, make dux run that provider as
  configured, and dux says once which argument it was. Each CLI's section lists them.
- **Your own `resume_args`:** `resume_args` other than the ones dux ships or the CLI's
  plain "continue" (`--continue` or `-c`; `resume --last` for Codex; none or `--continue`
  for Copilot) are your choice, so dux writes `track_conversations = false` to the
  provider's block once and says how to turn tracking back on: remove `resume_args`, or
  set them back to the shipped value, and set `track_conversations = true`.
- **No updates inside dux:** the CLI does not update itself while dux runs it.

## What dux adds to a launch

dux writes nothing into any CLI's own settings files, and your own settings, plugins and
hooks still apply. For a CLI whose conversations it tracks, dux adds a few options and
variables to the launch itself: they open the right conversation, load dux's small hook or
plugin where the CLI has one, and keep the CLI from updating itself inside dux.

Those hooks and plugins live in a folder named `reporters/`, in `~/.config/dux` (`~/.dux`
on macOS), even when `XDG_CONFIG_HOME` or `DUX_HOME` put the rest of dux's files elsewhere.
Only you can write to it, and dux never removes it or anything in it: a conversation you
go on with later, inside dux or not, still finds what it started with.

## Claude Code

The default provider.

> [!IMPORTANT]
> Each Claude tab keeps its own conversation. The tab follows `/clear`, `/resume` and
> `/branch`. `/fork` starts a copy elsewhere and the tab stays where it is. `/background`
> ends Claude in the tab, and the conversation goes on in the background under a new id;
> the tab keeps its own, which still opens the conversation as it was. What stops the tab
> from following is under **Not followed** below.

- **Not followed:** `--bare`, hooks turned off, or an organisation's
  `allowManagedHooksOnly` keep the hooks from running, so the tab keeps the conversation
  it started with. Arguments that choose a
  conversation or run without a screen (`--continue`, `--resume`, `--session-id`,
  `--fork-session`, `--from-pr`, `--teleport`, `--print`, `--worktree`, `--bg` and the
  like) make dux run the provider as configured.
- **Reopening:** a conversation that was never saved, or that is running in the
  background, does not reopen; the tab's card says so.
- **Agents from before this version:** an agent that ran Claude before continues its last
  conversation once with the provider's `resume_args`, then keeps it from its first
  message on; until that first message, each start continues again.
- **dux's folder:** `reporters/claude`, whose two hooks tell dux which conversation is on
  screen.
- **When Claude starts without dux's folder:** an organisation's `disableSideloadFlags`
  makes Claude refuse it, and dux does not use a folder that others can write to. dux
  warns you once, and until you restart dux, Claude tabs work like those of any other
  command: a start that resumes continues the folder's latest conversation. The
  conversations dux remembered before that are kept for when the folder works again. When
  your own arguments hold `--plugin-dir`, `--plugin-url`, `--agents` or `--mcp-config`,
  `disableSideloadFlags` refuses those too, and the tab's card shows Claude's words.
- **Your own settings:** your `--settings`, `--plugin-dir`, hooks and settings files reach
  Claude exactly as you wrote them, a leading `~` included. dux does not read, merge or
  copy them; Claude loads dux's folder beside yours.
- **In the background:** a copy that `/background` or `/fork` starts keeps loading dux's
  folder, so `claude attach` and `claude respawn` keep working, in dux or outside it.
  Attaching one in a tab never changes which conversation that tab keeps.
- **Status:** reported by Claude Code itself from 2.1.295, with nothing to set. It reads
  Working while a command Claude left running still runs. An older Claude is judged by its
  screen; [Attention indicators](/docs/attention-indicators#a-cli-that-reports-nothing)
  says what helps.
- **Pasted paths:** handed over exactly as written. Claude strips one pair of quotes and
  then unescapes, so quoting would only corrupt an apostrophe in the path.

## Codex

> [!IMPORTANT]
> Each Codex tab keeps its own conversation. The tab follows `/new`, `/clear`, `/resume`
> and `/fork` at once, and looking at a subagent leaves it where it is. A conversation you
> never sent a message in was never saved by Codex, so such a tab starts a new one next
> time.

- **Not followed:** a subcommand, an opening prompt, `-C`/`--cd`, `--worktree`, `--remote`
  or `--cloud` in the provider's `args` runs Codex as configured.
- **The window title:** inside dux, Codex's window title shows the conversation's id and
  name, in place of a title you set yourself; that is how the tab follows a switch.
- **The hook:** dux also passes Codex a hook that tells dux which conversation you are
  in. Codex asks you once to approve it, listing it as "dux: keeps this tab's
  conversation", and does not ask again after a dux update. If you decline, dux stops passing it, says so once, and writes `approval_hook = false` to the
  provider's block; the tab still follows through the title. When Codex could not ask
  you (its hooks feature is off, or the `args` hold `--dangerously-bypass-hook-trust`), or
  dux cannot find or read the file where Codex keeps your answer, dux does not take that
  for a no.
  Set it back to `true` (in the providers dialog in the browser, with
  `dux providers edit codex --approval-hook yes`, or in `config.toml`) and Codex asks
  again. Your own `hooks.` setting in the provider's `args` keeps dux's hook out.
- **Reopening:** a conversation Codex saved is kept even when Codex quit before its
  name showed in the title.
- **Agents from before this version:** the first start of a Codex agent that ran before
  continues its folder's last conversation once, and the tab keeps that one from then on.
- **Status:** reported by Codex itself from 0.164.0, with nothing to set. Codex says its
  turn is done while a command or subagent it left still runs, so the agent reads Idle,
  or Needs you if you were away, until the work ends. dux has Codex notify whether or
  not it thinks its terminal has focus, which is how a question asked in the middle of a
  turn reaches it. When your own Codex config or the launch's profile sets
  `tui.notification_condition`, dux leaves it as you set it, and that question shows only
  as far as your setting lets Codex send it.
- **Pasted paths:** single-quoted, because Codex reads its input like a shell and takes
  only one token: a bare path with a space in it would fail silently.
- **Attachment length:** Codex accepts at most 1000 characters in one attachment. Past
  that, dux still saves the file and shows you its full path to reference yourself,
  rather than sending something Codex would silently ignore.

## OpenCode

> [!IMPORTANT]
> From OpenCode 2.4.4 on, each OpenCode tab keeps its own conversation. The tab follows
> `/new`, `/fork` (a fork is a conversation of its own) and a pick from the session list,
> idle ones included. Looking at a subagent's session, however deep, keeps the tab on the
> conversation that started it. A conversation from `/new` counts from its first message,
> so quitting right after `/new` reopens the conversation before it.

- **Not followed:** arguments that choose the conversation themselves (`--continue`,
  `--session`) or run OpenCode without a screen (`--prompt`, or a subcommand such as
  `run`) make dux run the provider as configured. A conversation you pick from another
  folder keeps working in its own folder, as OpenCode always does. In an OpenCode whose
  plugins cannot tell a subagent's session from its parent's, the tab keeps the
  conversation it has and does not follow a switch inside OpenCode, though a reopen that
  lands on the home screen still gives the card.
- **Reopening:** before a reopen, dux asks OpenCode, with your `--server` or
  `--standalone` if you pass one, whether the conversation still exists, and only
  OpenCode's own answer that it does not stops the start. When OpenCode opens its home
  screen or another conversation before you type anything, dux stops it, and the tab's
  card offers the two buttons.
- **Agents from before this version:** an agent that ran OpenCode before continues its
  earlier conversation once, then keeps it.
- **dux's plugin:** `reporters/opencode/tui.ts`, added after the plugins your `cli.json`
  lists, so yours keep loading, and so do the ones OpenCode finds in its config and
  project folders. dux reads `cli.json` from the folder that launch of OpenCode uses. If
  you set `OPENCODE_CLI_CONFIG_CONTENT` yourself, dux keeps your keys and your plugins and
  adds its own. If dux cannot read your `cli.json`, that variable or the path of its
  plugin folder, OpenCode starts without dux's plugin, the status line and a browser
  notice name what could not be read, and the tab keeps the conversation it started with.
- **Run as configured:** an older OpenCode, or one dux does not track, resumes per
  worktree. If resuming hangs before OpenCode shows anything, dux waits three seconds,
  then starts it fresh instead of leaving you with a blank screen.
- **Status:** from dux's plugin, which reports each tab's own conversation, so two tabs
  of one agent never show each other's state. The plugin also says a command left running
  is Working, and a failed turn is Failed. A tab OpenCode starts without the plugin is
  judged by its screen.
- **Pasted paths:** go in as written.

## Copilot

> [!IMPORTANT]
> Each Copilot tab keeps its own conversation, so a tab never lands in another project's
> conversation. The tab follows `/new` and `/resume`; quitting right after `/new` reopens
> the conversation before it.

- **Not followed:** with `COPILOT_HOME` set, or a session started with `--sandbox`,
  Copilot does not report switches, so the tab keeps the conversation it started with.
  Arguments that choose the conversation themselves (`--resume`, `--continue`,
  `--session-id`, `--name`, `--connect`, `--worktree`) or run Copilot without a screen
  (`--prompt`, `--acp`) make dux run the provider as configured; the status line and a
  browser notice name the argument and what it does.
- **Agents from before this version:** the first start of a Copilot agent that ran before
  starts a new conversation, and the status line and a browser notice say the earlier ones
  are in Copilot's own `/resume` list.
- **Status:** reported by Copilot itself from 1.0.107, with nothing to set. It reads
  Working while a command Copilot left running still runs. Copilot says it is idle while
  it asks whether you trust a folder, so that one question does not light up.
- **Pasted paths:** go in as written. Copilot is closed source, so that form is the safe
  default rather than a measured one, and `web_dragdrop_paste` in its provider block
  changes it if your version wants quoting.

## Grok

xAI's Grok CLI, started as `grok`. The pasted-path form and how a running tab handles a
recreated working copy have not been measured separately for Grok; dux treats both as it
does for Claude Code.

> [!IMPORTANT]
> Each Grok tab keeps its own conversation. In any folder, the tab follows `/new`,
> `/fork`, and `/resume` or a pick to a conversation that is not open. A return to a
> conversation still open in the same Grok is followed only at your next message there,
> and only in a folder you trusted in Grok. Grok's subagents never change the tab's
> conversation, and a Grok you start in another terminal never moves the tab.

- **Not followed:** go back to a conversation still open in the same Grok and close the
  tab before sending a message, and the tab reopens the conversation before it. A switch
  the hook does not see, made just before Grok exits, is lost. An agent you start from
  Grok's dashboard becomes the tab's conversation; in a trusted folder your next message
  brings the tab back to the one on screen. Arguments that choose the conversation or
  where it runs (`--continue`, `--resume`, `--session-id`, `--fork-session`, `--cwd`,
  `--worktree`) or run Grok without a screen (`-p`, `--single`, `--prompt-file`,
  `--prompt-json`, or a subcommand such as `sessions`) make dux run the provider as
  configured.
- **Trusting the folder:** Grok runs a plugin's hooks only in a folder you trusted, and
  nothing on its screen says when it skipped them. Trusting the folder in Grok is what
  lets the tab follow a return to a conversation still open in the same Grok. dux never
  trusts a folder for you and never sets `GROK_FOLDER_TRUST`.
- **Reopening:** when the tab's conversation does not open, Grok stays up with a picker
  over a new conversation of its own. If that new conversation shows up before you type
  anything, dux stops Grok and the tab's card offers the two buttons. If you typed first,
  the tab keeps its conversation until you pick or open another one in Grok, or, in a
  folder you trusted, send a message in the one Grok opened.
- **Agents from before this version:** an agent that ran Grok before continues its
  earlier conversation once, then keeps it.
- **dux's folder:** `reporters/grok`, whose two hooks tell dux which conversation you are
  in. Grok prints a line about it each time: on a new conversation a notice about the
  folder, on a reopened one that it keeps the folders the conversation was made with. dux
  also reads the list of open conversations Grok keeps in `GROK_HOME` (`~/.grok` unless
  you set it).
- **When Grok starts without dux's folder:** a Grok that does not know `--plugin-dir`
  refuses it, and dux does not use a folder that others can write to. dux warns you once,
  and until you restart dux it still follows your Grok tabs, except for a return to a
  conversation still open in the same Grok: the tab then keeps the one it left. When your
  own arguments hold `--plugin-dir`, the tab's card shows Grok's words instead.
- **Sign-in:** Grok asks you to sign in the first time it runs. Run `grok login` in a
  terminal if you would rather do it ahead of time. When you drive a remote dux, the first-run
  sign-in opens a browser on the server, so run `grok login --device-auth` instead.
- **Run as configured:** an older Grok, or one dux does not track, continues the most
  recent conversation for that worktree's directory with its own `--continue`. If
  resuming hangs before Grok shows anything, dux waits three seconds, then starts it
  fresh.
- **Status:** reported by Grok itself, with nothing to set, under tmux too.
  Grok says its turn is done while a command or subagent it left still runs, so the agent
  reads Idle, or Needs you if you were away, until the work ends.
- **Copying:** text you copy inside Grok goes by `clipboard_passthrough`, under tmux too;
  see [Terminal capabilities](/docs/terminal-capabilities#forwarding-what-the-agent-emits).
- **Pasted paths:** go in as written, the form dux uses for Claude Code. That is assumed
  rather than measured for Grok, and `web_dragdrop_paste` in its provider block
  changes it if your version wants quoting.
- **Your own block:** a `[providers.grok]` you wrote yourself keeps every key you set. If
  you run a different CLI named `grok`, set `resume_args = []` (or its own resume flags),
  because dux fills in `--continue` otherwise.

## Antigravity

Google's Antigravity CLI, started as `agy`.

> [!IMPORTANT]
> From agy 1.5.31 on, each Antigravity tab keeps its own conversation. A new tab is
> recorded from its first message. The tab follows `/new`, `/clear`, `/resume` and
> `/fork` made while agy is idle. agy's own `--continue` does not keep to the folder: it
> can pick a conversation made in a parent or a child folder.

- **Not followed:** a `--settings` that names a file, or gives text that is not a JSON
  object, is left as you wrote it, so dux adds nothing to it, runs the provider as
  configured and says once which of the two it is. Arguments that choose the conversation
  themselves (`--continue`, `--resume`, `--conversation`), send an opening prompt
  (`--prompt-interactive`), or run agy without a screen (`--print`, `--prompt`,
  `--remote-agent`, or a subcommand such as `models`) do the same. When dux runs without
  its control socket (it says so when it starts; `[server] control_socket` sets where the
  socket goes), agy tabs continue with `resume_args` as an untracked provider's do, and
  `dux.log` says so once; the next start of dux with its socket keeps each tab's
  conversation again.
- **Reopening:** a conversation agy does not have opens empty, with a warning. dux sees
  that before you type anything, stops the run, and the tab's card offers the two buttons.
- **Agents from before this version:** an agent that ran agy before continues its earlier
  conversation once with the provider's `resume_args`, then keeps it.
- **Your title command:** dux's one `--settings` sets agy's `title` to run
  `reporters/report`, which tells dux the conversation on screen. agy keeps only the last
  `--settings` it is given, so dux folds your own JSON `--settings` into it: every key you
  set still applies. Your title command, from your `--settings` or else from
  `~/.gemini/antigravity-cli/settings.json`, still runs and shows its title as before,
  even after an update removed the dux that started the tab; the tab follows your
  switches again once it starts in the new dux. dux only reads that file, takes nothing
  from it but the title setting, never writes it, and keeps nothing else of what agy
  hands the title command. If dux cannot read the file, or your title is not a command,
  the launch goes on without your title and dux says so once, with what to change.
- **Status:** reported by agy itself from 1.4.0, with nothing to set. It reads Working
  while a command agy left running still runs. An agy that reports nothing shows Needs
  you for an approval, a question or a plan to review that waits on you, and Working while
  it or a command it left runs.
- **Pasted paths:** go in as written; not measured for `agy`, and `web_dragdrop_paste` in
  its provider block changes it.
- **Your own block:** a `[providers.agy]` you already had keeps every value exactly as you
  wrote it, including no `resume_args` if you left them out.

## Marks in the browser

The browser labels an agent with the mark of the tool it runs when dux recognises the
program behind the provider. The match is on the program's file name, not the name you
gave the provider block, so a provider named `work` whose command is `/opt/bin/claude`
shows the Claude mark, while a provider running an unknown program, or one on an older
server that does not say which program it runs, shows the robot.

In the header above the terminal, the agent's name always carries the robot, and the name
of the tool beside it carries that tool's mark. With several tabs, that is the mark of the
tab on screen. A tool dux has no mark for keeps a small processor icon there, so the two
never show the same robot.

![The browser workspace showing the Claude mark on the refactor-cache sidebar row and beside the tool's name in the header above the terminal, with the robot beside the agent's name and on agents wearing the fallback robot, the Claude, Codex and OpenCode marks on refactor-cache's tab strip, and the Change provider submenu listing the Antigravity, Codex, Copilot, Grok and OpenCode marks, a check beside the current claude, and the robot for an unknown provider.](/screens/provider-marks.png)

These marks are the trademarks of their owners. dux shows each one only to label the tool
it belongs to, and dux is not affiliated with or endorsed by those owners. An owner who
wants a mark removed can ask through the
[issue tracker](https://github.com/patrickdappollonio/dux/issues) and it is removed.

## Changing any of this

Every value above is a setting in the provider's `[providers.<name>]` block: the command
and its arguments, the resume arguments, how a pasted path is quoted, and whether scrolling
is forwarded. The config file explains each key inline, and
[Custom CLI agents](/docs/custom-agents) walks through adding a new one.
