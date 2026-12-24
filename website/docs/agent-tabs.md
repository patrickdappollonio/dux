---
title: Agent tabs
description: Run several provider sessions inside a single agent, all sharing one worktree, with resume handled automatically per provider for whichever tab is on its own.
group: Guides
order: 11
---

A single agent can hold several provider sessions side by side, all pointed at its one
git worktree. Claude thinking about the refactor in one tab, Codex sanity-checking a
migration in another, both editing the *same* checkout.

Tabs live in a strip at the top of the agent's terminal. A brand-new agent has exactly
one tab, and the strip stays hidden until you add a second. Turn on **Always show tab
strip** (a Preferences row on the web, `toggle-always-show-tabs` in the terminal UI's
palette, or `always_show_tab_strip` under `[ui]`) if you would rather see it from the first
tab on. An agent's terminal dock (in the browser, [the terminal dock](/docs/web-workspace#the-terminal-dock))
has a strip of its own, and the two show and hide together on both surfaces: both appear
once the agent has a second tab or a second terminal, or while the setting is on.

> [!NOTE]
> The browser's [theater mode](/docs/web-workspace#theater-mode-one-pane-no-chrome) takes
> the strip away along with the rest of the chrome. The tabs keep running, and leaving
> theater brings the strip back where you left it.
>
> While you are in it, a tab that needs you, or whose last turn failed, shows up like this:
>
> - **Agents list and the tab's pill:** both come back when you leave theater.
> - **Desktop notification:** only for the agent on screen, when its CLI sends a
>   notification of its own, you turned them on, and the dux window is in the background.
>   A tab that needs you or a failed turn raises none by itself.
> - **On a computer:** the browser tab's title and favicon still count it.
> - **On a phone:** nothing says so until you leave the mode.

## Every tab is equal

No tab is the main one, and none is a helper to another. Every tab is a provider session in the agent's shared worktree,
and they all behave the same. This is the strip in the browser:

![Three provider tabs on one agent, the first one active and wearing a small pin, with a plus button for adding another.](/screens/agent-tabs-strip.png)

The one difference is a small pin after the first tab's name, shown whenever the agent has
two or more tabs. It marks the agent's first tab. On the web, selecting a stopped agent
lands on the tab it was last showing, wherever it sits in the strip. If that is the first
tab it starts right there; any other tab waits, saying it isn't running until you click
*Start session*. The terminal UI draws the pin as `⚲`, and there nothing starts just because
you looked at an agent, so the pin only says which tab is first. The pin moves when you move
it, or when the first tab closes and its place passes on.

![The terminal UI tab strip with the first tab wearing the ⚲ pin after its name.](/screens/tui-tabs-strip-ordinals.png)

- **On the web**, the `+` button on the strip adds a tab running the project's default
  provider immediately. The dropdown attached to it picks a different one.
- **In the terminal UI**, the `new-agent-tab` palette command opens a picker of your
  configured providers with the project default preselected. With only one provider
  configured it skips the picker.
- **A provider whose command dux cannot find** is flagged where you choose it: a small
  exclamation on the `+` and beside its name in the dropdown on the web, and a note on its
  row in the picker in the terminal UI. It is only a warning, so the tab still opens. See
  [When a provider's command is not installed](/docs/custom-agents#when-a-providers-command-is-not-installed).
- **To retarget a tab later**, use its `⋯` menu on the web, the
  `change-agent-provider` palette command in the terminal UI, or
  `dux agents tabs set <agent> <tab> --provider <name>` from a shell.

> [!NOTE]
> An agent holds at most 20 tabs by default. Change it with
> `agent_tabs_max` under `[ui]` (`0` means the default, and values above 100 are held to
> 100). Adding a tab past the cap is refused.

## How resume works

A tab of a CLI whose conversations dux tracks keeps **its own** conversation: dux records
which conversation each tab has, follows you when you switch conversations inside it, and
reopens exactly that one, so every tab of that CLI comes back to its own conversation at
once. [Supported agents](/docs/supported-agents) lists those CLIs and what happens with an
older one. Two tabs cannot have one conversation open at once: the second one's card names the
agent whose tab has it, and starts nothing.

Every other provider resumes with its own "continue where we left off" flag, which is tied
to the *directory* **and to that provider**, not to a specific conversation. Tabs of two
different providers can both resume at once, but two tabs of the *same* provider would
both reopen the identical conversation.

So for those providers dux hands the resume slot to a tab **only when it is the sole tab of
its provider coming up**, meaning no other tab running that provider is already live or
launching.

- **A different-provider sibling** never blocks it.
- **Tab position** has nothing to do with it.
- **Reopening a fully stopped agent:** each provider picks up where it left off.
- **A second tab of the same provider** launched on top of a running one starts clean.
- **A folder shared by several standalone agents:** a provider continues there only
  when no other agent in the folder has run it, or another provider that runs the same
  command or the same CLI, because that flag would reach for the other agent's
  conversation. Otherwise it starts fresh, and the status line or toast names the other
  agent; a stopped tab's card says so, and names it, before you start it.

> [!NOTE]
> A tab you **create** always starts fresh, whatever else is running. The resume slot is
> for tabs coming back up: an agent you reopen, or a dormant tab you launch. Making a new
> tab never reaches for a previous conversation.

### "Resume" reopens the *newest* conversation, not a particular tab

For a provider whose conversations dux does not track, dux does not know which
conversation belonged to which tab. When it hands a tab the
resume slot, it passes the provider's own continue flag, and that flag grabs the
**most-recent** conversation in the worktree.

Walk it through:

1. You have a tab of such a provider mid-conversation, and you quit dux.
2. Every tab comes back dormant, and you launch that tab.
3. It comes up alone for its provider, so dux passes the provider's `resume_args`, such
   as `--continue`.
4. The CLI reopens the latest conversation in that folder, which is the one you were just
   in.

It *looks* as if dux resumed that exact tab, but a different tab of the same provider,
launched first, would have taken the very same conversation.

> [!TIP]
> dux cannot target an **older** conversation for you. Start a fresh tab and use the
> provider's own "resume a past session" or history command.

## Switching between tabs

On the web, click a pill. Tabs are deep-linkable, so the URL points right at one and a
reload brings you back to it. Each tab you switch to is a step in the browser's history,
like a browser tab, so Back takes you to the tab you were on before.

A tab that needs you wears a cyan dot on its pill, and one whose last turn failed wears a red one.

![The tab strip with three tabs: claude active, then two stand-in tabs, the first with a cyan dot for Needs you and the second with a red dot for Failed.](/screens/agent-tabs-strip-attention.png)

### Reordering tabs

Tabs sit in the order you give them, like tabs in a browser. Drag a tab along the strip and
drop it where you want it: on the web with the mouse, or with a press and hold on a touch
screen, and in the terminal UI with the mouse. The terminal UI also has the
`move-tab-left` and `move-tab-right` palette commands, which move the focused tab one place
and tell you when it is already at that end.

- **New tabs** always join at the right-hand end.
- **The order is kept** across restarts, and is shared between the terminal UI and the web.
- **From the command line:** `dux agents tabs move <agent> <tab> <to>` places a tab
  among the agent's tabs.
- **Order is only for looking at.** Moving the first tab does not change which tab is the
  agent's first, and resume never depends on position.
- **A strip reorders within itself.** A tab never moves to another agent.

dux also remembers, per agent, whichever tab you had focused last. Jump to a different
agent and back (on the web, a sidebar click or the plain `#/agent/<id>` link; in the
terminal UI, reselecting the agent) and you land on that same tab.

- **The memory survives restarts** and is shared between the terminal UI and the web.
- **A closed tab is never resurrected.** You land on the agent's first tab instead, and so
  does a deep link to a tab that has since been closed.

> [!NOTE]
> An explicit deep link always wins over the remembered tab, and following one does not
> overwrite what dux remembers. A link a coworker sends you never changes which tab you
> land on next time you reopen the agent yourself.

In the terminal UI, switching is keyboard-driven and every key is yours to rebind; the
in-app help overlay shows your current bindings.

- **Chords:** the defaults are modifier chords, and chords stay dux's even while you type
  into the agent in the windowed pane, so you can hop tabs mid-sentence.
- **Numbers:** each tab carries its position number, so the switch-by-number keys have a
  visible address.
- **Activity:** a tab reports what its own session is up to, with the same cues the agent
  list uses: a spinner while that tab's provider is working, and a blinking dot when it
  wants you (cyan) or its last turn failed (red).
- **Highlight:** the tab you are looking at is the highlighted one.
- **The dock:** while an agent's [terminal dock](/docs/ordering-the-sidebar#terminals-beside-their-agent)
  has focus, the next and previous tab keys, the switch-by-number keys and the move-tab
  commands act on its terminals instead, whose tabs are numbered the same way.
- **Terminals:** a project or standalone terminal with several shells shows them in
  the same strip, and the same keys and commands act on them (see
  [terminals with several tabs](/docs/ordering-the-sidebar#terminals-with-several-tabs)).
  In the terminal UI that strip shows once the terminal has a second tab, or from the first
  tab while **Always show tab strip** is on.

This is the terminal UI strip: the third tab is highlighted because it is the tab on
screen.

![The terminal UI tab strip above an agent's terminal, three numbered tabs for the same provider with the third one highlighted.](/screens/tui-tabs-strip-ordinals.png)

> [!IMPORTANT]
> Fullscreen gives every key straight to the agent and does not draw the strip at all.
> Minimize first to hop between tabs.

Only tabs 6 and 7 ship with a switch-by-number key. Most terminals send the other
`Ctrl`-digit chords as something else: `Ctrl-1` and `Ctrl-9` as a plain digit, `Ctrl-2`
as `Ctrl-Space`, `Ctrl-3` as Escape, `Ctrl-8` as Backspace, and `Ctrl-4` and `Ctrl-5` as
two control characters that dux already binds to other actions. Step to those tabs with
the next and previous tab actions, or bind your own key to `select_tab_1` through
`select_tab_9`; the help overlay names the keys now bound. A new config file carries each unbound one as a commented-out row ready to
fill in, and the help overlay names the tab numbers that still have no key.

An older config file may still hold `select_tab_` rows set to the `Ctrl`-digit chords
that were once the defaults. dux reads a row that is exactly its old default as unbound and
says nothing about it; a key you chose yourself is kept.

## Closing tabs

Every tab closes, the **first** one included, as long as the agent has another tab to
fall back on. Closing one ends that session, so dux asks you to confirm. Like a browser
tab, closing the tab you are looking at lands you on the tab to its right, or the one to its
left when it was the last. Closing the
agent's **last running** tab detaches the whole agent: it leaves the sidebar's active list
(unless one of its terminals is still running) but stays in Projects, ready to reopen. A
tab whose program does not exit at once stays in the strip as Closing until it has; see
[A tab or terminal that is slow to close](#a-tab-or-terminal-that-is-slow-to-close).

![A running tab's menu open over the tab strip, offering Change provider…, Make first tab, Stop tab… and Close tab….](/screens/agent-tab-actions-menu.png)

In the browser, a middle click on a tab does the same as **Close tab…** in its menu: it
asks you to confirm, and nothing closes until you do. Where the menu entry is unavailable,
on an agent's only tab or on a tab of an agent or terminal another device is driving, the middle click does
nothing. It never selects the tab or reorders the strip.

A separate **Detach agent…** action stops every one of the agent's tabs at once and parks
it in Projects. Deleting the agent takes every tab with it. See
[Detaching an agent](/docs/web-agents#detaching-an-agent) for what detaching does and how
long it waits.

### Closing the first tab hands its place on

Closing an agent's first tab promotes the **leftmost remaining tab** to first, and the
confirmation names it before you commit. The promoted tab is untouched otherwise: same conversation,
same process if it was running. It becomes the tab the agent opens on, and the agent's
own link now opens it; a link saved to the tab itself still opens it too.

> [!IMPORTANT]
> An agent always has a first tab, so its **only** tab cannot be closed. dux says so
> and leaves it open, in the same words on both surfaces: on the web the *Close tab*
> entry is greyed out with the reason beneath it, and in the terminal UI the close key
> answers with that note instead of a confirmation.
>
> Add another tab first, or detach the agent to stop everything it is running (the Task
> Manager's **Force stop** on the agent's row does the same, without the shutdown wait).

### Choosing the first tab

Any tab can be made the agent's first tab. The pin moves to it, and from then on it is the
tab that starts and resumes the agent, and the agent's provider is the one it runs. Stop
the agent and start it again and it comes back on that tab. Nothing else changes: the
strip keeps its order, and no tab restarts or loses its conversation. The move itself
starts nothing: a browser that has the stopped tab on screen keeps its **Start session**
card. From then on it starts the way a stopped first tab does: on the web, clicking its
pill starts it, and so does opening the agent from the list when it opens on that tab. dux confirms the move naming the
tab, and says so when the tab already was first.

- **On the web:** **Make first tab** in the menu of any tab that is not already first.
- **In the terminal UI:** the `make-first-tab` palette command, which acts on the focused
  tab.
- **From the command line:** `dux agents tabs make-first <agent> <tab>`.

While another device is driving the agent, the move is refused like any other change to
it; on the web the entry is greyed out with the reason.

### Stopping a tab keeps it

To end a tab's session without throwing the tab away, stop it instead. dux asks first,
then ends the tab's process; the tab stays in the strip, dormant, ready to start again.

- **On the web:** **Stop tab…** in a running tab's menu.
- **In the terminal UI:** the `stop-agent-tab` palette command, which acts on the focused
  tab.
- **From the command line:** `dux agents tabs stop <agent> <tab>`.

Stopping the agent's **last running** tab detaches the agent, the same as closing it
would. Any tab can be stopped, an agent's only tab included. The web menu leaves the entry
out for a tab that is not running. In the terminal UI and from the command line, stopping
such a tab, for example one that was running when dux last exited, keeps it from coming
back when dux starts again, and a start of it that is still waiting never runs.

### Closing a tab is one-way

> [!CAUTION]
> Closing a tab is one-way. It throws away the tab's slot, its position, and whatever
> provider you retargeted it to, with no undo. Your **conversation** is not thrown away:
> it stays in your provider's own history. For a tab that kept its own conversation, the
> message on closing names the command that opens it again
> ([see below](#when-a-tabs-own-conversation-does-not-open)). For any other tab, start a
> fresh tab and use the provider's own history, such as Claude's `/resume` list, to dig
> it back up.

## A tab or terminal that is slow to close

Closing a running tab or terminal asks its program to exit, the way closing a terminal
window does, and most programs are gone at once. One that takes its time, or ignores the
request, does not disappear while it is still running: it stays where it was and reads
**Closing**, with a dotted circle (`◌`) in the color of a detached agent, until the
program has exited. A closing tab's pill reads it, and so does the row of a project or
standalone terminal in the list once every tab of it is closing. This works the same for
an agent's tabs, an agent's terminals and project and standalone terminals, on both
surfaces. The one difference is an agent's only terminal, whose strip is hidden while it
is the only tab there:

- **In the browser** its strip shows while it closes, so its pill reads Closing there too.
- **In the terminal UI** the strip stays hidden, so its card says it is closing.

A project or standalone terminal's strip is never hidden, so a closing tab of it always
shows its pill.

![A standalone terminal with two tabs in the browser: the second tab's pill reads Closing, and its card fills the pane where the terminal screen was, with a Force stop… button.](/screens/web-terminal-closing.png#full)

![The terminal UI with a standalone terminal closed: its row in the list wears the dotted circle and reads Closing, and the pane shows a Closing card instead of the terminal.](/screens/tui-terminal-closing.png)

- **How long dux waits.** dux gives the program the top-level `shutdown_timeout_seconds` in
  your `config.toml` (30 seconds by default, and not the key of the same name under
  `[server]`), then force-stops it. Either way the tab or terminal leaves once its program is
  gone, and a message says whether it exited by itself or had to be force-stopped.
- **What it shows.** Selecting it shows a card in place of its screen that says it is closing
  and how to force-stop it. It takes no typing and cannot be started or reopened, and the
  tabs beside it keep their numbers while it closes.
- **Closing it again force-stops it** at once, without waiting out the rest. dux asks first,
  with Cancel focused. A terminal's confirmation warns that whatever still runs in it is
  gone; for a tab, the message after the force-stop says so.
  - **In the browser:** **Force stop…** on its card, in its pill's `⋯` (the only entry
    there) or in the `⋯` of a terminal in the list whose every tab is closing; a middle
    click on its pill asks the same.
  - **In the terminal UI:** the close binding or the `close-tab` or `close-terminal`
    palette command on it; the card names the one that reaches it from where the focus is.
  - **From the command line:** the same `rm` again; see
    [the command line](/docs/command-line#commands).
- **A terminal with several tabs** reads Closing in the list only once every one of its
  tabs is closing; until then only the closing tab's pill does. Closing the whole terminal
  closes its running tabs as usual and force-stops the ones already closing, and the
  confirmation says how many. A terminal whose every tab is closing takes no new tab, and
  in the browser its control for a new tab is disabled.
- **An agent** whose last running tab is closing reads Detached, as it would had you stopped
  that tab.
- **When what it belongs to goes too:**
  - Deleting the agent force-stops its closing tabs and terminals at once.
  - Force-stopping the agent, with **Force stop** in the browser's Task Manager or
    `dux agents stop --force`, force-stops its closing tabs.
  - Removing a project takes its closing terminals out of the list at once; their shells
    still get the rest of the wait before dux force-stops them. Its agents' closing tabs
    and terminals go as they do when an agent is deleted.
  - Quitting dux waits for closing programs within the quit's own shutdown wait, and
    force-stops whatever is still running when it ends.
- **What it is not.** The Task Manager does not list closing programs, and nothing about
  them is kept: after a restart no tab or terminal reads Closing.

## What happens on restart

Tabs come back **dormant**: they are there and no processes are running. A tab that
comes up alone for its provider resumes automatically, per the rule above, which again
means the newest conversation in the worktree rather than a specific tab's; a tab that
keeps its own conversation reopens that one.

With `auto_reopen_agents` on, dux starts by itself every tab that was running when it
last exited or crashed. A tab that keeps its own conversation reopens that one; a
provider that does not comes back only in an agent's first tab, and only when it has
`resume_args`. A tab you stopped, or whose program exited cleanly, stays dormant. See
[auto-reopening agents on startup](/docs/creating-agents#auto-reopening-agents-on-startup).

### Normal restart

- **On the web,** selecting the agent opens the tab it was last showing, wherever it
  sits in the strip. If that is its **first tab**, it starts right there: that is the
  tab the agent is, and asking for the agent is asking for it. Any other tab waits: it
  says it isn't running until you click *Start session*, so a tab you added deliberately
  does not spring back to life just because you looked at it, and the first tab stays
  dormant too until you open it.
- **If the agent's only tab stops while you are looking at it** (you quit the provider, or
  stopped the tab), the web stays on the agent rather than sending you home, and the tab
  shows the idle screen described below. It does not start again until you click *Start
  session* or click the agent's row again.
- **In the terminal UI,** nothing starts just because you looked at it, the first tab
  included. A dormant extra tab shows a *Tab not running* card naming the key that
  launches it, and a detached agent comes back through the reconnect action.

### When the last run ended badly

If a tab's **last run ended badly**, that tab waits for you too, first tab included. It says it isn't running and only *Start
session* launches it. A run ended badly when:

- **it failed to launch,**
- **the provider exited with an error,** or
- **it was over in under five seconds,** whatever status it exited with, because a provider
  that quits that fast usually never came up.

The five-second rule only applies when nobody used the run. Anything you send it counts: a
keystroke, a paste, a dropped file, a click or scroll in the pane, or a macro. So opening
an agent and quitting it straight away, even with a macro that types `/exit` for you, is
you ending the run rather than the run failing, and the tab goes on starting when you
select it.

Without this gate, a tab that cannot come up would try again every time you
selected the agent, and there would be no way to look at the agent without restarting the
thing that keeps failing. Once a run succeeds, or you stop the tab yourself, or you restart
dux, the tab is back to starting on selection.

### What a dormant tab shows

It is the same on the terminal UI and the web UI, and it is one of two things:

- **A tab that is not running** shows the dux idle screen, logo and rotating tip and
  all, with a *Start session* button under it.
- **A tab whose last run ended badly** shows a card instead: how the run ended and how
  long ago (a failed launch and the error it gave, an exit status, or a run that was over
  in under five seconds with nothing sent to it), and, under *Last output*, the last few
  lines the run had on screen.

That last output is usually where the answer is: a provider refusing to resume a
conversation that is already open somewhere else says so on its way out.

### When a tab's own conversation does not open

For a tab that keeps its own conversation, a reopen that finds nothing never replaces the
conversation and never starts anything by itself. The tab's card shows the CLI's own last
lines and says what dux knows: that the conversation could not be reopened, when the CLI
said it does not exist or is open somewhere else, and otherwise only that the run ended
before the conversation opened. Both cards offer two buttons: **Try
again**, and **Start a new conversation**, which starts a new conversation in the tab and
replaces the old one only once that start goes ahead. In the browser it is also in the
stopped tab's menu; in the terminal UI it is also the `start-new-conversation` palette
command, and the card's buttons take focus with the same keys a dialog's buttons do.

![A stopped tab's card in the browser: the tab's conversation could not be reopened because the CLI says it does not exist, the CLI's own last line under Last output, and the Try again and Start a new conversation buttons.](/screens/stopped-tab-conversation-gone.png)

When the conversation is open in another tab, nothing starts: the card names the agent
whose tab has it and adds a third button, **Go to that tab**, on both surfaces. In the
browser, a stopped agent's band says the same sentence, and the short card shown beside
its running terminals offers the same buttons as the full card. Once the tab that had the
conversation is closed, or its agent deleted, the card goes and the tab
is an ordinary stopped tab again: in the browser an agent's first tab starts when it is on
screen, and any other waits for you to start it.

Closing such a tab tells you where its conversation went: the message names the command
and the folder that open it in the CLI itself, in the terminal UI's status line and in the
browser's notice, which has a **Copy command** button. A tab that closes because its CLI
exited cleanly says the same.

### When a resume is refused

You do not have to open the agent to see why a resume failed. When a resume was over in
seconds, nobody had a chance to send it anything, and it left something readable behind,
however short, dux raises a notice once the agent has no other tab running. It says the
agent could not resume its previous session and quotes the provider's own last words,
remedy and all: a toast in the browser, and the status line in the terminal UI, which also
raises it when the refused tab is the agent's original tab and that agent is on screen. While another of
its tabs still runs, you only hear that the tab exited.

The card still has the full output.

What happens to the tab depends on what the run left on screen:

- **Something readable** (even a single line like *No conversation found to continue*):
  dux keeps the tab exactly as it ended, repeats those words, and waits for you to start a
  fresh session yourself. It makes no difference whether the CLI treated that as an error:
  many CLIs print their refusal and exit with success, and you get the message either
  way.
- **Nothing readable at all,** a blank screen or only the control codes a CLI writes on
  its way in and out: there is nothing to quote, so dux treats it as nothing to resume,
  starts a fresh session on its own, and tells you it did.
