---
title: Known issues
description: Things that look broken until you know why, from agent sign-ins and copies on another device to terminals after a restart, plain HTTP, and shared lockouts.
group: Reference
order: 95
---

These are the things that look broken unless you know why. Each one says what is going
on, what to do about it, and where the full story lives.

## Agent CLIs

### Signing in to an agent CLI from another device goes nowhere

An agent's sign-in tries to open a browser on the machine dux runs on, which is not the
one in front of you when you drive dux from a laptop or a phone. Every CLI also prints a
sign-in link, and what to do with it depends on the CLI:

- **Claude Code**: open the printed link on any device, sign in, and paste the code the
  page shows back into the CLI. This works from anywhere.
- **Codex**: after you sign in, the browser is sent back to an address on the dux machine
  itself (`127.0.0.1`, port `1455`).
  - Finish the sign-in on that machine, or
  - from another computer, forward the port over SSH with
    `ssh -L 1455:127.0.0.1:1455 <host>` and open the link on your own computer, or
  - run `codex login --device-auth`, if your organisation allows device-code sign-in.
- **OpenCode**: its browser sign-ins also return to the dux machine (ChatGPT accounts use
  port `1455`), so the same advice as Codex applies.
- **Grok**: its first-run sign-in opens a browser on the dux machine. Run
  `grok login --device-auth` instead, which xAI documents for headless and remote machines.
- **Copilot**: set a GitHub token in the environment as `COPILOT_GITHUB_TOKEN`, `GH_TOKEN`
  or `GITHUB_TOKEN`.
  - It has to be a fine-grained personal access token with the "Copilot Requests"
    permission; classic `ghp_` tokens are not accepted.
  - Put it in dux's `[env]` table so every agent gets it, or use device-code sign-in if your
    organisation allows it.
  - Read [keeping secrets out of `[env]`](/docs/configuration#keeping-secrets-out-of-env)
    before you paste a token into the file.

### Copying inside an agent CLI lands on the wrong clipboard

A copy made inside a CLI (Claude Code's `/copy`, say) reaches your browser only when the
CLI sends it through the terminal. What each CLI does depends on the platform:

- **macOS, Claude Code, OpenCode and Copilot:** the copy goes through the terminal *and*
  into the Mac's own clipboard.
- **macOS, Codex:** it writes only the Mac's clipboard, so its copies never reach a remote
  browser.
- **Linux:** a CLI that can reach a desktop session may write that desktop's clipboard
  instead.

Even a copy that does arrive has to be accepted by your browser, which only allows it
within a few seconds of your last key press or click (about 5 in Chrome). A later copy shows
a message with the start of the text and a **Copy** button, as long as the dux tab has
focus: a copy that arrives while you are in another window is lost without a message. That
message appears only in the tab driving the terminal, never in one that is only watching it. See
[programs that write your clipboard](/docs/web-workspace#programs-that-write-your-clipboard) for the
full story, and [what plain HTTP costs](/docs/tailscale#plain-http-costs-you-a-few-browser-features).

> [!TIP]
> The way around all of it: select the text in the terminal pane yourself. That always
> copies on your own device.

### A second tab of the same CLI starts with a blank conversation

A CLI's "continue" picks up the newest conversation in the folder, not a particular tab's,
so two tabs of the same CLI would both open the same one. A tab of a CLI whose
conversations dux tracks keeps its own conversation, so this is about any other command,
such as one of your own. dux gives the resume to a tab
only when it is the only tab of its CLI coming up, and any tab you create starts fresh. To
reach an older conversation, use the CLI's own history or resume command in a fresh tab.
See [how resume works](/docs/agent-tabs#how-resume-works).

### Copilot conversations from before this version are not reopened

dux has never resumed Copilot, so it has no record of which conversation a Copilot tab had
before this version. Such a tab starts a new conversation the first time; the older ones
are still in Copilot's own `/resume` list. From then on each Copilot tab reopens its own.
See [Copilot](/docs/supported-agents#copilot).

### The working spinner drops to idle for a moment while you type or scroll

For an agent whose CLI reports nothing about its status, "working" means the agent printed
something in the last second. Your own typing is echoed back, and scrolling makes the
agent redraw, so dux ignores the agent's output for about a second after each key or
scroll rather than calling your own echo work. An agent whose CLI reports its own status
(all six that come wired in) does not do this. The spinner comes back on its own as soon as
the agent prints again.

### "Needs you" sometimes misses, or fires when nothing is needed

The six CLIs that come wired in tell dux when they wait on you, with a few gaps: Copilot
says it is idle while it asks whether you trust a folder, and Codex and Grok say a turn is
done while a command they left still runs. A CLI that reports nothing is judged by its
terminal bell and desktop notifications, which depend on the CLI and its settings, and text
an agent prints can carry them by accident. See
[when nothing lights up](/docs/attention-indicators#when-nothing-lights-up).

### A custom agent shows as a failed run when its launcher exits right away

A tab that ends within 5 seconds with no input is treated as a CLI that never came up, so
it waits for you with its last output instead of closing. Any input, a macro included,
exempts a run.

A launcher that starts the real program and exits, or hands off to a program in the
background, looks exactly the same.

**The fix:** make the launcher stay in the foreground, for example by ending it with `exec`
and the real program, so the tab lives as long as the program does.

See [what happens on restart](/docs/agent-tabs#what-happens-on-restart) for the card such a
tab shows, and [custom agents](/docs/custom-agents) for setting one up.

### A dropped file's path doesn't reach the agent intact

Some agent CLIs misread the pasted path, and the file is not attached. Either way **the file
is still saved** and the toast names where. dux cleans up the name of a file it saves for an
agent, but not the folders above it, so two things can go wrong:

- **A folder with an apostrophe or a backslash in its name** (a project folder called
  `Bob's app`, say) is misread by some CLIs.
- **A very deep path.** Codex ignores any paste longer than 1000 characters, so the path
  never reaches it as a path.

What to do:

- For an agent dux made, the folders above the file are dux's own folder and the project's
  name in dux, not the project's folder, so renaming or moving that folder changes nothing.
  Give the project a name without an apostrophe or a backslash (its `name` in
  `[[projects]]`) and create a new agent.
- For a standalone agent, rename its folder, or move it somewhere with a shorter path.
- Set `[ui] upload_directory` to a shorter folder.
- If a path arrives with stray quotes or backslashes, the provider's `web_dragdrop_paste`
  setting may help.

See [what is known to fail](/docs/dropping-files#what-is-known-to-fail).

## Terminals

### Terminals don't come back after dux restarts

A terminal exists only while its shell runs, so it ends when dux does. Agents come back
after a restart, and terminals stay closed. See
[companion terminals](/docs/web-workspace#companion-terminals).

### A full-screen program looks garbled after you reconnect

Letters where box-drawing lines were, odd tab spacing, or a misplaced cursor: a few rarely
used terminal settings can't be restored when you reconnect, and some full-screen programs
use them. It fixes itself the next time the program redraws, so resize the window or use
the program's own redraw key.

### Dragging doesn't select text in a program that uses the mouse

In the web terminal a plain drag selects text even when the program in the terminal uses
the mouse. When yours goes to the program instead, either you are holding **Shift**
(**Option** on macOS), which hands a drag to the program, or the `ui.drag_selects_text`
preference is off, and then **Shift** (**Option** on macOS) with a drag is what selects.
[Select text](/docs/web-workspace#select-text) in the pane's menu selects either way. See
[Selecting while a program uses the mouse](/docs/web-workspace#selecting-while-a-program-uses-the-mouse).

## In the browser

### Some browser features are missing over plain `http://`

Browsers switch off a few features on a plain-HTTP address that is not `localhost`:
right-click paste (`Ctrl+v` still works), desktop notifications, and installing dux as
an app. Copies from an agent still work, with the **Copy** button described
[above](#copying-inside-an-agent-cli-lands-on-the-wrong-clipboard). Open dux on
`localhost`, or put HTTPS in front of it with `tailscale serve`, and all of them come back.
See
[what plain HTTP costs](/docs/tailscale#plain-http-costs-you-a-few-browser-features).

## Editor

### Deleting a file in the editor is permanent

There is no trash on the server: a delete removes the file, or the folder and everything
in it, straight from disk. For the same reason, moving something onto a name that is
already taken is refused rather than overwriting it. See
[creating, renaming, moving and deleting files](/docs/web-editor#creating-renaming-moving-and-deleting-files).

## Git

### Switching branches or pulling can delete ignored files

git treats ignored files as disposable, so when the incoming branch tracks a path where an
ignored file or folder stands, git replaces it. dux refuses when that path holds something
it knows about, such as an agent's worktree, and lets git have its way otherwise. Move
anything that matters aside first. See
[switching and pulling safely](/docs/creating-agents#switching-and-pulling-safely).

### The startup command does not run in a worktree of your own

When you start an agent in a worktree you made yourself, dux leaves that worktree exactly as
it is, so the project's startup command does not run there, on any surface. When the
project has one, the browser's caution before you create the agent says so, and so does
the note the terminal UI and the browser show once it starts. If the worktree needs the
command, run it once the agent is there:

- **In the browser:** **Rerun startup command** in the agent's `⋯` menu.
- **In the terminal UI:** the `rerun-startup-command-on-agent` palette command.
- **From the command line:** `dux agents startup rerun <agent>`.
- **By hand:** open a terminal in the worktree and run the command yourself.

The run goes to the agent's startup command logs like any other. See
[a worktree of your own](/docs/creating-agents#a-worktree-of-your-own).

### Submodules are not updated by dux's pulls and switches

dux's pulls and branch switches move the submodule pointer but leave the submodule's files
where they are, even when your git config sets `submodule.recurse`. Run
`git submodule update` yourself when you want them to follow. See
[switching and pulling safely](/docs/creating-agents#switching-and-pulling-safely).

## Server

### A wrong-password lockout hits everyone behind the same address

Failed sign-ins are counted per address, and an address can be many people: a shared
office connection, or a proxy that hides the real addresses so every visitor looks the
same. Wrong guesses by anyone there slow down everyone there, and with the default
settings five of them block everyone there, unless a proxy hid the real address: an
address dux cannot verify is only slowed, and never written to the block list. See
[failed sign-ins and blocked addresses](/docs/web-login#failed-sign-ins-and-blocked-addresses)
and, behind a proxy,
[one client IP for everybody](/docs/public-hosting#the-console-shows-one-client-ip-for-everybody).

### Only one dux can run per config folder

A second dux started against the same config folder stops at once with an "already
running" message. You rarely need a second: see
[running both at once](/docs/faq#can-i-run-the-terminal-ui-and-the-browser-at-the-same-time).
