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
> place dux lets you pick a provider, like the six below. No adapters, no plugins. See
> [Custom CLI agents](/docs/custom-agents).

## What every agent gets

The same treatment, whichever CLI is behind the agent:

- Its own git worktree and branch, or a folder you already have for a standalone agent.
- The mouse wheel forwarded to it whenever it asks for the mouse, and page keys when it
  takes over the whole screen.
- Files dropped or pasted onto its pane land in the worktree and the path is typed for it.
- Several tabs in one worktree, each its own provider session with its own conversation.
- A clean start: the variables a CLI sets for the programs it runs, such as
  `CLAUDE_CODE_SESSION_ID` or `CODEX_THREAD_ID`, are not passed on, so an agent you start
  from inside another agent's tab does not take that agent's conversation for its own. A
  variable you set in `[env]` still reaches the CLI.
- Its own variables and the basics, not everything dux was started with: on a new install
  an agent gets the basics, the variables of the CLI it runs (such as `ANTHROPIC_*` for
  Claude), the connection and desktop groups, and the names you list in `passthrough`.
  [Which variables an agent inherits](/docs/configuration#which-variables-an-agent-inherits)
  has the groups and how to see what was held back.

Where the agents differ is in resuming, in how they announce that they need you, and in
how they read a pasted path. That is what the table and notes below cover.

| Agent | Command | Resumes its conversation | Attention signal |
|---|---|---|---|
| Claude Code | `claude` | Yes, each tab its own | Yes, out of the box |
| Codex | `codex` | Yes, each tab its own | After a one-line setting |
| OpenCode | `opencode` | Yes, each tab its own | No signal today |
| Copilot | `copilot` | Yes, each tab its own | Progress yes, finished turn after a setting |
| Grok | `grok` | Yes, each tab its own | Not verified yet |
| Antigravity | `agy` | Yes, each tab its own | Not verified yet |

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
itself under. For a command with one of those names, dux runs it once with `--version`
and believes the answer, so a `copilot` that is really something else is not mistaken
for Copilot. That check gets exactly the variables the CLI's agents get under
`[agent_environment]`, its own group included, plus the switches that keep it from
updating, and nothing else dux inherited; after you change `[agent_environment]`, dux
asks again. A command with any other name is never run to find out: it simply runs as
configured.

For a wrapper script with another name, set `cli = "claude"` (or the CLI it wraps) in its
provider block, and dux asks the wrapper instead. `track_conversations = false` turns all
of this off for one provider, which then runs like any other command.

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

## Claude Code

The default provider.

> [!IMPORTANT]
> Each Claude tab keeps its own conversation. dux chooses a new conversation's id before
> Claude starts and reopens that conversation by its id. When you switch inside Claude
> with `/clear`, `/resume` or `/branch`, the tab follows within a quarter of a second;
> `/fork` starts a copy elsewhere and the tab stays where it is. `/background` ends Claude
> in the tab, and the conversation goes on in the background under a new id; the tab
> keeps its own id, which still opens the conversation as it was. An agent that ran
> Claude before this version continues its last conversation once with the provider's
> `resume_args`, then reopens by id from its first message on; until that first message,
> each start continues again.

- **How it follows:** each launch gets `--plugin-dir` with a folder of dux's,
  `reporters/claude` in `~/.config/dux` (`~/.dux` on macOS), whose two hooks,
  `SessionStart` and `UserPromptSubmit`, tell dux which conversation is on screen. The
  folder's path and content are the same for every version and install of dux, only you
  can write to it, and dux never removes it. If dux cannot use it, for example because
  others can write to it, Claude starts without it, and a warning on the status line and
  in the browser says why, once per run of dux. Until dux restarts, Claude then runs as
  a provider dux does not track (see **Not followed**); remove what the warning names and
  restart dux to have the folder back. dux writes nothing into Claude's
  own settings files, and Claude's update prompt is off inside dux
  (`DISABLE_AUTOUPDATER=1`).
- **Your own settings:** your `--settings`, `--plugin-dir`, hooks and settings files reach
  Claude exactly as you wrote them, a leading `~` included. dux does not read, merge or
  copy them; Claude loads dux's folder beside yours.
- **In the background:** a copy that `/background` or `/fork` starts loads dux's folder
  again each time it starts, so `claude attach` and `claude respawn` keep working, in dux
  or outside it. Its hooks never change which conversation a tab keeps. In a tab where you
  run `claude attach`, what they report does reach the tab, and dux refuses it, because it
  comes from a Claude the tab did not start. Outside dux they do nothing.
- **Not followed:** `--bare`, hooks turned off, or an organisation's
  `allowManagedHooksOnly` keep the hooks from running, so the tab keeps the conversation
  it started with. An organisation's `disableSideloadFlags` makes Claude refuse to start
  with `--plugin-dir`: dux then leaves its folder out of Claude's launches until dux
  restarts, starts the tab again without it, and says so once per run in a warning on the
  status line and in the browser. Without the folder dux cannot tell which conversation a
  tab shows, so Claude runs as a provider dux does not track: the tab that was refused
  starts a new conversation, or continues the folder's latest one when it was reopening,
  and from then on a start that resumes continues the folder's latest conversation with
  the provider's `resume_args`, as two tabs of one folder do for any untracked command.
  No tab claims a conversation dux no longer follows, and the conversations dux recorded
  stay as they were for when the folder is back. When your
  own arguments hold `--plugin-dir`, `--plugin-url`, `--agents` or `--mcp-config`, Claude
  refuses those too, and the tab's card shows Claude's words. Arguments that choose a conversation or run without a screen
  (`--continue`, `--resume`, `--session-id`, `--fork-session`, `--from-pr`,
  `--teleport`, `--print`, `--worktree`, `--bg` and the like) make dux run the provider as
  configured, and say so once; `track_conversations = false` does the same.
- **Reopening:** when Claude cannot open the tab's conversation (it was never saved, or it
  is running in the background), the tab keeps it and starts nothing by itself: its card
  shows Claude's words with **Try again** and **Start a new conversation**.
- **Needs-you indicator:** works with no setup. If yours stays dark, set
  `preferredNotifChannel: "terminal_bell"` in Claude's own settings.
- **Pasted paths:** handed over exactly as written. Claude strips one pair of quotes and
  then unescapes, so quoting would only corrupt an apostrophe in the path.

## Codex

> [!IMPORTANT]
> Each Codex tab keeps its own conversation. dux asks Codex to put the conversation's id
> in its window title, so when you switch conversations inside Codex (`/new`, `/clear`,
> `/resume`, `/fork`) the tab follows at once, and reopens that one conversation by its id
> next time. Looking at a subagent leaves the tab where it is.

- **The hook:** dux also passes Codex a hook that reports the conversation at each of your
  messages, and the hook wins when the two disagree. Codex asks you once to approve it;
  the hook's text is the same for every dux version and install, so it does not ask
  again. If you decline, dux stops passing it, says so once, writes
  `approval_hook = false` to the provider's block, and the title works alone. dux reads
  your answer from Codex's own `config.toml`, and only once Codex has saved the tab's
  conversation beside it; with no such file, or with a wrapper that keeps Codex's files
  elsewhere through its own `CODEX_HOME`, dux takes nothing for a no. Nor does it when
  Codex could not ask: its hooks feature off, under its name `hooks` or its older name
  `codex_hooks` (`--disable hooks`, `-c features.hooks=false` or
  `-c 'features={hooks=false}'` in the provider's `args`, or `hooks = false` under
  `[features]` in Codex's `config.toml` or in the file of the profile the `args` name
  with `-p`), or `--dangerously-bypass-hook-trust` in the `args`. When dux cannot read
  that profile's file, it takes nothing for a no either. Set it back
  to `true` (in the providers dialog in the browser, with
  `dux providers edit codex --approval-hook yes`, or in `config.toml`) and Codex asks
  again. Your own `hooks.` setting in the provider's `args` keeps dux's hook out.
- **Reopening:** when Codex cannot find the tab's conversation, the tab keeps it and starts
  nothing by itself: its card shows Codex's words with **Try again** and **Start a new
  conversation**. A conversation you never sent a message in was never saved by Codex, so
  such a tab starts a new one. One Codex saved is kept even when Codex ended before its
  name showed in the title: dux looks for Codex's file once the run has finished shutting
  down, and again before the tab's next start, which waits for that look, so a
  conversation Codex saves as it shuts down is found.
- **Not followed:** a subcommand, an opening prompt, `-C`/`--cd`, `--worktree`, `--remote`
  or `--cloud` in the provider's `args` runs Codex as configured, and dux says which
  argument it was. Codex takes a subcommand only before a prompt, so a prompt leaves no
  room to reopen a conversation.
- **Agents from before this version:** the first start of a Codex agent that ran before
  continues its folder's last conversation once, and the tab keeps that one from then on.
- **Needs-you indicator:** set `tui.notification_method` in Codex's config to any value
  to light up dux's attention indicators.
- **Pasted paths:** single-quoted, because Codex reads its input like a shell and takes
  only one token: a bare path with a space in it would fail silently.
- **Attachment length:** Codex accepts at most 1000 characters in one attachment. Past
  that, dux still saves the file and shows you its full path to reference yourself,
  rather than sending something Codex would silently ignore.

## OpenCode

> [!IMPORTANT]
> From OpenCode 2.4.4 on, each OpenCode tab keeps its own conversation. dux chooses a new
> conversation's id before OpenCode starts and reopens that conversation by its id. When
> you switch conversations inside OpenCode (`/new`, `/fork`, or a pick from the session
> list, idle ones included), the tab follows; a fork is a conversation of its own. Looking
> at a subagent's session keeps the tab on the conversation that started it, however deep
> the subagent is. A conversation from `/new` counts from its first message, so quitting
> right after `/new` reopens the conversation before it. An agent that ran OpenCode before
> this version continues its earlier conversation once, then keeps it by id.

- **How dux follows it:** dux gives each launch a small plugin of its own, written to
  `reporters/opencode/` in dux's folder, and passes it in `OPENCODE_CLI_CONFIG_CONTENT`
  after the plugins your `cli.json` lists, so yours keep loading, and so do the ones
  OpenCode finds in its config and project folders. If you set
  `OPENCODE_CLI_CONFIG_CONTENT` yourself, dux keeps your keys and your plugins and adds
  its own. dux reads `cli.json` from the folder that launch of OpenCode uses, and only
  the variables `[agent_environment]` lets through reach it. If dux cannot read your
  `cli.json`, that variable or the path of its plugin folder, OpenCode starts without
  dux's plugin, the status line and a browser notice name what could not be read, and the
  tab keeps the conversation it started with. In an OpenCode whose plugins cannot tell a
  subagent's session from its parent's, dux's plugin reports no conversation, so the tab
  keeps the conversation it has and does not follow a switch inside OpenCode; it still
  reports the home screen, so a reopen that lands there gives the card.
- **Reopening:** before reopening, dux asks OpenCode whether the conversation still
  exists, with the variables the launch gets and your `--server` or `--standalone` if you
  pass one. Only OpenCode's own answer that it does not exist counts; any other failure
  lets the launch go ahead. When OpenCode says it does not exist, the tab starts nothing;
  when OpenCode opens its home screen or another conversation before you type anything,
  dux stops it. Either way the tab keeps its conversation, and its card offers **Try
  again** and **Start a new conversation**. A conversation open in one tab cannot be
  opened in a second one.
- **Not followed:** arguments that choose the conversation themselves (`--continue`,
  `--session`) or run OpenCode without a screen (`--prompt`, or a subcommand such as
  `run`) make dux run the provider as configured, and dux says which argument once.
  `track_conversations = false` runs it as configured too. A conversation you pick from
  another folder keeps working in its own folder, as OpenCode always does.
- **Your own `resume_args`:** anything but the shipped `--continue` or `-c` is your
  choice, so dux writes `track_conversations = false` to the provider's block once and
  says how to turn tracking back on.
- **Updates:** OpenCode does not update itself inside dux.
- **Run as configured:** an older OpenCode, or one dux does not track, resumes per
  worktree. If resuming hangs before OpenCode shows anything, dux waits three seconds,
  then starts it fresh instead of leaving you with a blank screen.
- **Needs-you indicator:** none that dux can see today, because its notifications go
  through plugins. Its rows never light up on their own; when a future version rings a
  bell, dux picks it up with no change on your side.
- **Pasted paths:** go in as written.

## Copilot

> [!IMPORTANT]
> Each Copilot tab keeps its own conversation. dux chooses a new conversation's id before
> Copilot starts and reopens that conversation by its id, so a tab never lands in another
> project's conversation. When you switch conversations inside Copilot (`/new`,
> `/resume`), the tab follows; quitting right after `/new` reopens the conversation before
> it. Conversations from before this version are still in Copilot's own `/resume` list.

- **Reopening:** when Copilot cannot find the tab's conversation, the tab keeps it and
  starts nothing by itself: its card shows Copilot's words with **Try again** and **Start
  a new conversation**. A conversation open in one tab cannot be opened in a second one;
  that tab's card names the agent that has it.
- **Not followed:** with `COPILOT_HOME` set, or a session started with `--sandbox`,
  Copilot does not report switches, so the tab keeps the conversation it started with.
  Arguments that choose the conversation themselves (`--resume`, `--continue`,
  `--session-id`, `--name`, `--connect`, `--worktree`) or run Copilot without a screen
  (`--prompt`, `--acp`) make dux run the provider as configured. dux names the argument
  and what it does once, in the status line and in a browser notice; a notice raised
  with no browser open waits for the next one to open. `track_conversations = false`
  runs it as configured too.
- **Your own `resume_args`:** a provider whose `resume_args` are not the shipped ones (for
  Copilot, anything but none or `--continue`) is your choice, so dux writes
  `track_conversations = false` to its block once and says how to turn tracking back on:
  remove `resume_args` and set `track_conversations = true`.
- **Agents from before this version:** the first start of a Copilot agent that ran before
  starts a new conversation, and the status line and a browser notice say the earlier ones
  are in Copilot's own `/resume` list.

- **Progress:** Copilot reports it on its own, so the working spinner is accurate with
  no setup.
- **Needs-you indicator:** its finished-turn bell ships switched off (since v1.0.55), so
  turn the terminal bell back on in Copilot's config if you want a completed turn
  flagged.
- **Pasted paths:** go in as written. Copilot is closed source, so that form is the safe
  default rather than a measured one, and `web_dragdrop_paste` in its provider block
  changes it if your version wants quoting.

## Grok

xAI's Grok CLI, started as `grok`. The pasted-path form and how a running tab handles a
recreated working copy have not been measured separately for Grok; dux treats both as it
does for Claude Code.

> [!IMPORTANT]
> Each Grok tab keeps its own conversation. dux chooses a new conversation's id before
> Grok starts and reopens that conversation by its id. When you switch with `/new`,
> `/fork`, or `/resume` to a conversation that is not open, the tab follows almost at
> once. A return to a conversation still open in the same Grok is followed at your next
> message there, and only in a folder you trusted. Known gap: go back to a conversation
> still open in the same Grok and close the tab before sending a message, and the tab
> reopens the conversation before it. An agent that ran Grok before this version
> continues its earlier conversation once, then keeps it by id.

- **How dux follows it:** Grok keeps a list of the conversations its running processes
  have open, `active_sessions.json` in `GROK_HOME` (`~/.grok` unless you set it). While a
  Grok tab runs, dux looks at that list four times a second and follows the conversation
  the tab's own Grok opened last; a Grok you start in another terminal never moves the
  tab. When a conversation closes and the one before it is last again, the tab moves to
  that one only if the list still says so at the next look, a quarter of a second later,
  because Grok writes a fork or an exit in several steps. Every start also gets
  `--plugin-dir` with a folder of dux's, `reporters/grok` in `~/.config/dux` (`~/.dux` on
  macOS), whose `SessionStart` and `UserPromptSubmit` hooks tell dux which conversation
  you are in. On a new conversation Grok shows a one-line notice about the folder, and
  only the folder's hooks load there. On a reopened conversation Grok says that it keeps
  the folders the conversation was made with; dux gives the folder on a reopen for the
  conversations you start there with `/new`. The folder's path and content are the same for
  every version and install of dux, only you can write to it, and dux never removes it,
  because Grok keeps using the folder a conversation was made with. If dux cannot use it,
  Grok starts without it until dux restarts, and a warning on the status line and in the
  browser says why, once per run of dux. Grok tabs stay tracked through the list; what
  they miss is a return to a conversation still open in the same Grok, where the tab keeps
  the conversation it left. Remove what the warning names and restart dux to have the
  folder back. dux writes nothing into Grok's own
  settings files, and Grok's update prompt is off inside dux
  (`GROK_DISABLE_AUTOUPDATER=1`).
- **Trusting the folder:** Grok runs a plugin's hooks only in a folder you trusted, and
  nothing on its screen says when it skipped them. The list works in every folder, so new,
  reopened, forked and picked conversations are followed either way. What trusting the
  folder in Grok adds is the return to a conversation still open in the same Grok, which
  the list does not show: dux's hook catches it at your next message. dux never trusts a
  folder for you and never sets `GROK_FOLDER_TRUST`.
- **A Grok without `--plugin-dir`:** a Grok that does not know the option refuses to start
  with it. dux then starts the same conversation again without its folder, leaves the
  folder out of Grok's launches until dux restarts, and follows the list alone, which
  misses only a return to a conversation still open in the same Grok. A warning on the
  status line and in the browser says so once per run of dux. When your own arguments
  hold `--plugin-dir`, the
  tab's card shows Grok's words instead.
- **Reopening:** when the tab's conversation does not open, Grok stays up with a picker
  over a new conversation of its own. If that new conversation shows up before you type
  anything, dux stops Grok, the tab keeps its conversation, and its card offers **Try
  again** and **Start a new conversation**. If you typed first, the tab keeps its
  conversation for as long as Grok shows only the one it opened by itself. In any folder,
  a conversation you pick in Grok's picker, or one you open after that, becomes the
  tab's. In a folder you trusted, a message you send in the conversation Grok opened
  makes that one the tab's too; in a folder you did not trust dux cannot see that
  message, so the tab keeps its conversation until you pick or open another one. A
  conversation open in one tab cannot be opened in a second one.
- **Not followed:** Grok's subagents never change the tab's conversation. An agent you
  start from Grok's dashboard becomes the tab's conversation; in a trusted folder your next
  message brings the tab back to the one on screen. A switch the hook does not see, made
  less than a quarter of a second before Grok exits, is lost. Arguments that choose the
  conversation or where it runs (`--continue`, `--resume`, `--session-id`,
  `--fork-session`, `--cwd`, `--worktree`) or run Grok without a screen (`-p`,
  `--single`, `--prompt-file`, `--prompt-json`, or a subcommand such as `sessions`) make
  dux run the provider as configured, and dux says which argument once.
  `track_conversations = false` runs it as configured too.
- **Your own `resume_args`:** anything but the shipped `--continue` or `-c` is your
  choice, so dux writes `track_conversations = false` to the provider's block once and
  says how to turn tracking back on.
- **Sign-in:** Grok asks you to sign in the first time it runs. Run `grok login` in a
  terminal if you would rather do it ahead of time. When you drive a remote dux, the first-run
  sign-in opens a browser on the server, so run `grok login --device-auth` instead.
- **Run as configured:** an older Grok, or one dux does not track, continues the most
  recent conversation for that worktree's directory with its own `--continue`. If
  resuming hangs before Grok shows anything, dux waits three seconds, then starts it
  fresh.
- **Needs-you indicator:** not verified yet, so its rows may not light up on their own.
- **Pasted paths:** go in as written, the form dux uses for Claude Code. That is assumed
  rather than measured for Grok, and `web_dragdrop_paste` in its provider block
  changes it if your version wants quoting.
- **Your own block:** a `[providers.grok]` you wrote yourself keeps every key you set. If
  you run a different CLI named `grok`, set `resume_args = []` (or its own resume flags),
  because dux fills in `--continue` otherwise.

## Antigravity

Google's Antigravity CLI, started as `agy`.

> [!IMPORTANT]
> From agy 1.5.31 on, each Antigravity tab keeps its own conversation. agy chooses a new
> conversation's id itself, so a new tab starts plain and is recorded from its first
> message; dux reopens it with `--conversation`. When you switch conversations inside agy
> while it is idle (`/new`, `/clear`, `/resume`, `/fork`), the tab follows. An agent that
> ran agy before this version continues its earlier conversation once with the provider's
> `resume_args`, then keeps it by id. agy's `--continue` does not keep to the folder: it
> can pick a conversation made in a parent or a child folder.

- **How dux follows it:** each launch gets one `--settings` value whose `title` is a
  command of dux's, which agy runs whenever it redraws and which tells dux the
  conversation on screen. agy keeps only the last `--settings` it is given, so dux takes
  your own JSON `--settings` into its value: every key you set still applies, and your
  title command, from your `--settings` or else from `~/.gemini/antigravity-cli/settings.json`
  in the launch's home, runs with the same input through the `sh` on your `PATH`, as agy
  runs it, keeps the title's other settings such as its padding, and shows its title as
  before, without waiting for dux: agy sees its output, its exit status and its end, and
  stops it as it would without dux.
  dux's command is `reporters/report` in `~/.config/dux` (`~/.dux` on macOS), whose path
  stays the same when an update removes the dux that started the tab: your title then
  still shows, and the tab follows your switches again once it starts in the new dux.
  dux only reads that file, takes nothing from it but the title setting, and never writes
  it. If dux cannot read the file, or your title is not a command, the launch goes on
  without your title and dux says so once, with what to change. dux keeps nothing else of
  what agy gives the title command.
- **Without a control socket:** agy's reports reach dux only through it, so a dux that
  runs without one starts agy tabs the way an untracked provider's start, continuing with
  `resume_args`, records nothing for them and says so once in `dux.log`. The next start
  of dux with its socket keeps each tab's conversation again.
- **Reopening:** a conversation agy does not have opens empty, with a warning. dux sees
  that before you type anything, stops the run, and keeps the tab's conversation; its card
  offers **Try again** and **Start a new conversation**. A conversation open in one tab
  cannot be opened in a second one.
- **Not followed:** a `--settings` that names a file, or gives text that is not a JSON
  object, is left as you wrote it, so dux adds nothing to it, runs the provider as
  configured and says once which of the two it is. Arguments that choose
  the conversation themselves (`--continue`, `--resume`, `--conversation`), send an
  opening prompt (`--prompt-interactive`), or run agy without a screen (`--print`,
  `--prompt`, `--remote-agent`, or a subcommand such as `models`) do the same, as does
  `track_conversations = false`.
- **Your own `resume_args`:** anything but the shipped `--continue` or `-c` is your
  choice, so dux writes `track_conversations = false` to the provider's block once and
  says how to turn tracking back on.
- **Updates:** agy does not update itself inside dux.
- **Needs-you indicator:** not verified yet, so its rows may not light up on their own.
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

![The browser workspace showing the Claude mark on the refactor-cache sidebar row beside agents wearing the fallback robot, the Claude, Codex and OpenCode marks on refactor-cache's tab strip, and the Change provider submenu listing the Codex, Copilot, Grok and OpenCode marks alongside the robot for an unknown provider.](/screens/provider-marks.png)

These marks are the trademarks of their owners. dux shows each one only to label the tool
it belongs to, and dux is not affiliated with or endorsed by those owners. An owner who
wants a mark removed can ask through the
[issue tracker](https://github.com/patrickdappollonio/dux/issues) and it is removed.

## Changing any of this

Every value above is a setting in the provider's `[providers.<name>]` block: the command
and its arguments, the resume arguments, how a pasted path is quoted, and whether scrolling
is forwarded. The config file explains each key inline, and
[Custom CLI agents](/docs/custom-agents) walks through adding a new one.
