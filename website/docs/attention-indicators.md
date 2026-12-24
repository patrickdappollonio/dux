---
title: Attention indicators
description: What the sidebar, tab strips, browser tab and favicon say about each agent (Working, Needs you, Failed, Idle), what makes each go away, which CLIs report it themselves, and the settings.
group: Guides
order: 35
---

An agent that is blocked on you looks a lot like an agent that is busy. Both sit there
with output on screen, and one of them has been waiting an hour for you to say "yes, run
that command." dux shows which is which, where you are looking.

## The states

Every active agent carries one of these words on the second line of its sidebar row. An
agent with several tabs shows the highest state among its tabs, in this order:

| Word | What it means |
|---|---|
| **Needs you** | The CLI asks you a question or for permission, or finished a turn while you were not at its tab. |
| **Failed** | The last turn ended in an error. |
| **Typing** | You, or someone on another device, are typing into it. |
| **Working** | The CLI is working, or a command it started is still running (see [commands left running](#commands-left-running)). |
| **Idle** | Nothing is running and nothing waits for you. |

Failed sits just under Needs you until you have looked at it, and under Working after you
have. A stopped agent reads **Detached** or **Exited** instead. One whose last running tab
you closed reads **Detached** while that tab's program is still exiting, and the tab's
pill reads **Closing** until the program is gone. A closed terminal does the same: its
pill reads **Closing**, and a project or standalone terminal's row in the list reads it
too once every tab of it is closing, while an agent's own terminal has no row of its own.
In the terminal UI a terminal whose strip is hidden, such as one with no other tab, has no
pill while it closes; see [A tab or terminal that is slow to close](/docs/agent-tabs#a-tab-or-terminal-that-is-slow-to-close).

## Where each shows

- **In the terminal UI**, the status dot at the front of an agent's sidebar row, and of
  each tab's pill in the tab strip, shows the state:
  - A spinner while it works.
  - A blinking dot (`●`) for Needs you, cyan in the default theme, and a red one for
    Failed. Two quick blinks, a steady hold, repeat. The dot wins over the spinner, so an
    agent streaming its permission prompt reads as "needs you," not just "busy."
- **In the web UI**, the agent's icon does the same in the sidebar and in the mobile list:
  it pulses while the agent works, and turns cyan (Needs you) or red (Failed) with the
  blinking rhythm above.
  - The pill of the specific tab gets a small dot of the same color when you are running
    several tabs.
  - With an agent's terminal maximized and its strips hidden, the floating layout button
    has a dot beside it: cyan and blinking when the agent needs you, red and blinking
    after a failure, green and pulsing while it works.
  - On a phone, while one of an agent's terminals is on screen, the agent icon on the
    switch in the action flap does the same, with no dot, so an agent waiting on you is
    never hidden behind its terminal.
  - A docked terminal's pill pulses and bounces while something runs in it, like a tab
    pill.
  - Everything holds still if you have reduced-motion turned on.
- **The browser tab title** gains a count at its very front: `(2) fix-login — dux` when
  two agents need you or have a failed turn you have not looked at. A backgrounded tab
  updates the count without you visiting it.
- **The favicon** gets a small dot in the corner of the duck while the count is above
  zero, so it catches your eye from the tab strip, even while you are in another tab. The
  dot is cyan when any agent needs you and red when the only calls are failures.
  - The dot blinks with the same double pulse as the sidebar's, and each blink takes it away
    entirely rather than fading it.
  - In the rare browser that cannot keep that pace for a background tab, it falls back to a
    plain, slower on-off blink there.
  - It holds still if you have reduced-motion turned on.

Turning `attention_indicator` off (below) takes the tab-title count and the favicon dot
away at once, in every open browser tab, even for an agent that was already waiting.

This is the web sidebar.

![The sidebar with one agent lit cyan and marked Needs you, while the others carry on working.](/screens/attention-sidebar.png)

And this is the same moment in the terminal UI, where the accent dot and the words "Needs you" mark the one agent waiting on you.

![The terminal UI sidebar with one agent carrying a cyan dot and the words Needs you, the two agents below it idle.](/screens/tui-attention-sidebar.png)

A turn that failed reads **Failed**, in red. This is the web sidebar with one, beside an agent that needs you, agents that are working and agents that are idle.

![The sidebar with one agent lit cyan and marked Needs you, the agent below it lit red and marked Failed, two agents working and two idle.](/screens/attention-sidebar-failed.png)

And this is the terminal UI's list with the same two states.

![The terminal UI sidebar with one agent working, one with a red dot and the word Failed, one with a cyan dot and the words Needs you, and one idle.](/screens/tui-attention-sidebar-failed.png)

`dux agents tabs ls <agent>` prints the same state for each tab of an agent: `needs you`,
`failed`, `working`, `running` (alive and not working) or `stopped`. See the
[command line](/docs/command-line).

## What makes each go away

- **Working** ends when the CLI says the turn is over, or when you stop it. Stopping a
  turn yourself raises nothing.
- **Needs you, for a question or a permission request,** stays until you answer it or
  dismiss it. Looking at the agent does not clear it, and answering it from another
  device does.
- **Needs you, for a finished turn,** goes when you look at the agent. A turn that ends
  while you are at the agent's tab raises nothing, and the agent reads Idle at once.
- **Failed** stops pulsing when you look at the agent. The word stays until the agent
  works again. A turn that fails while you are at its tab shows the word without the
  pulse.

Looking means selecting the agent and focusing its terminal in the terminal UI, opening
its live view on the web, or typing into it. An agent you are already watching never
nags you. On the web, an agent kept out of sight behind its own terminal (a phone
showing the terminal, or a computer with the terminal maximized) is not being looked at,
so its flag stays up until it comes back on screen.

When you step away entirely, dux stops treating the focused agent as watched, so a fresh
request still lights up. Coming back holds the indicators for a short grace window; see
[the grace window](#the-grace-window) below.

## Which CLIs report their own status

All six agents that come wired in (Claude Code, Codex, OpenCode, Copilot, Grok and
Antigravity) tell dux what they are doing, so there is nothing for you to set. With
OpenCode, dux's own plugin does the telling; see [OpenCode](/docs/supported-agents#opencode).

A version too old to report, or a CLI that is not one of these six, shows what dux can
work out from the screen (see [a CLI that reports nothing](#a-cli-that-reports-nothing)).
dux does not warn you that a CLI is too old to report its status, so if an agent's state
looks off, update its CLI first; [When nothing lights up](#when-nothing-lights-up) has the
rest of the checks.
Whether each CLI is judged by what it reports or by the screen is one switch per provider;
see [Where each CLI's status comes from](#where-each-clis-status-comes-from).

A CLI can have its own switch to stop reporting. If you turned one off in the CLI's own
settings, the agent is judged by its screen until you turn it back on.

### Commands left running

An agent can finish its turn and leave a command running, such as a dev server or a
build. Claude Code, Copilot, Antigravity and OpenCode say so, and the agent reads
**Working** for as long as the command runs. Codex and Grok say the turn is done, so
they read Idle, or Needs you if you were away, while the command keeps running.

### The few gaps

- **Copilot** says it is idle while it asks whether you trust a folder, so that question
  does not light up. Every question after that does.
- **Codex** says it is working while it asks a question in the middle of a turn. dux
  catches that question from Codex's notification, and it shows Needs you until you look
  at the agent. If you set `tui.notification_condition` in Codex yourself, dux leaves
  your setting as it is, and the question shows only as far as your setting lets Codex
  send it. With `attention_on_bell` off, the question may not show either, because Codex
  can send it as a plain bell.

### A CLI that reports nothing

An older version of a known CLI, and any CLI of your own that does not speak the status
protocol described in [Custom CLI agents](/docs/custom-agents#a-cli-of-your-own-and-its-status),
is judged by its screen, its terminal bell and its desktop notifications:

- **Working** means it printed something in the last second, or its own progress report
  in the terminal says it is busy. Your own typing is echoed back and scrolling makes the
  agent redraw, so dux ignores the output for about a second after each key or scroll.
- **Needs you** means it rang the bell or sent a desktop notification, and **Failed** is
  never shown.

What each CLI sends depends on the CLI and its settings. These help:

- **Claude Code:** set `preferredNotifChannel: "terminal_bell"` in its settings, and dux
  catches the bell it rings on a permission prompt or a finished turn.
- **Codex:** set `tui.notification_method` in its config. Any value works.
- **Copilot:** turn the terminal bell on in its config if you want a finished turn
  flagged. It ships switched off.

> [!IMPORTANT]
> What such a CLI sends depends on the CLI and on whether it recognizes the terminal it is
> running in. An agent that thinks it is in a bare, unknown terminal often emits nothing at
> all, which is why dux presents a real terminal identity; see
> [Terminal capabilities](/docs/terminal-capabilities).

## Settings

Two switches and a timer live in the `[ui]` section, all on by default:

```toml
[ui]
# Show an indicator when an agent needs you: it asks a question, or it finishes a
# turn while you are not at its tab. A turn that failed shows one too. The TUI
# blinks a marker in the sidebar and on the tab; the web UI shows a dot, a
# browser-tab count, and a favicon dot. Set to false to turn them off everywhere.
attention_indicator = true

# For an agent whose CLI reports no status, also treat a plain terminal bell as a
# request for attention. A bell can occasionally ring for mundane reasons, so
# turn this off if you find it noisy. Has no effect when attention_indicator is
# false.
attention_on_bell = true

# Seconds the attention indicators stay visible after dux regains your
# attention, before the focused agent's needs-attention flag clears. Applies
# when you return to the dux browser tab (web UI) and when your terminal
# window regains focus (TUI). Gives you time to see which agent(s) wanted you
# before the indicator vanishes. Set to 0 to clear the indicator immediately.
# TUI note: requires a terminal that reports focus; under tmux, set
# `focus-events on`. Without focus reports the grace never applies: the
# focused agent's indicator clears right away.
attention_grace_seconds = 3
```

Turn `attention_on_bell` off if a chatty tool inside the session, a test runner or tab
completion, rings the bell for reasons that are not about you. Turn
`attention_indicator` off to silence the whole feature: Needs you never shows, and a
failed agent reads Failed without the pulse.

By default this feature stays inside dux: bells rung inside an agent's session are
consumed by dux and not passed on to the terminal you run dux in. Forwarding an agent's
real desktop notifications to your host terminal, or to your browser, is a separate
feature covered in [Terminal capabilities](/docs/terminal-capabilities). Only the
browser side needs an explicit permission grant.

### Where each CLI's status comes from

Each provider has a **Status** choice, `track_status`, on by default. On, dux shows the
status the CLI reports, and judges the screen only for a CLI that reports nothing. Off, dux
judges the screen alone, so every state above except Failed still shows, less exactly.

- **In the browser,** open the Providers dialog and pick **As the CLI reports it** or
  **From the screen** under **Status**. See [Custom CLI agents](/docs/custom-agents).
- **In `config.toml`,** set `track_status` in the provider's block. See
  [Anatomy of a provider](/docs/custom-agents#anatomy-of-a-provider).
- **On the command line,** pass `--track-status yes` or `no` to `dux providers add` or
  `dux providers edit`. See [the command line](/docs/command-line).

A change applies to a tab the next time it starts. Tabs already running keep what they
started with.

Turn it off for a CLI whose reports you find wrong, or for a program that prints
status reports for some other reason than telling dux how it is doing.

### The grace window

`attention_grace_seconds` only applies right after you return to dux (the browser tab on the
web, the terminal window in the terminal UI). While you stay put, watching an agent still
clears its flag at once. Through the Preferences dialog it accepts up to 300 seconds, and `0`
clears immediately.

> [!WARNING]
> The grace window needs a terminal that reports focus (DEC focus reporting, which kitty,
> ghostty, WezTerm, iTerm2, foot, alacritty and xterm all speak). On a terminal that never
> reports focus the grace never applies and the focused agent's flag clears right away.
>
> Inside tmux, add this to your `~/.tmux.conf`. tmux reports focus per pane, so switching
> tmux panes away from dux reads as unfocused.
>
> ```tmux
> set -g focus-events on
> ```

## When nothing lights up

Work down this list before concluding it is broken:

1. **Remember that the agent you are watching never lights up.** To see the indicator
   fire, ask the agent something and then switch to a different agent or tab.
2. **Check that `attention_indicator` is `true`.**
3. **Run `dux agents tabs ls <agent>`.** `running` means dux sees the tab alive and
   nothing reported. If the state is not the one you expect, the CLI may be too old to
   report its status, or its **Status** may be **From the screen**.
4. **Give it a moment.** A question that is answered within half a second never lights
   up. dux also holds fire briefly after you have just been typing at the agent, so a
   question you were clearly present for does not double-ding you.
5. **For a CLI that reports nothing, check what terminal it thinks it is in.** This is the
   number one cause of silence there. Open a companion terminal, which gets the same
   identity as the agent, and run `echo $TERM_PROGRAM`.
   - Seeing your real terminal, or `ghostty` on the web, means identity is doing its job.
   - An empty value is not proof of a problem: kitty, alacritty, foot and xterm never set
     it, and dux's forced `kitty` identity deliberately does not either. Under kitty look
     for `KITTY_WINDOW_ID` and `TERM` instead.
   - Check `[capabilities] terminal_identity` in your config. Full story in
     [Terminal capabilities](/docs/terminal-capabilities).
6. **For a CLI that reports nothing, ring the bell yourself.** Ask the agent to run
   `printf '\a'`. If the indicator lights up, dux works end to end and the silence is
   the agent's configuration. A CLI that reports its status ignores the bell by design.

> [!CAUTION]
> Signals reach dux as bytes in the agent's output, so anything the agent displays that
> contains the same bytes can forge or mask one: a printed status report or notification
> can flash a false state. `attention_on_bell = false` closes the bell, `track_status =
> false` closes the reports, and `attention_indicator = false` closes the indicator.
