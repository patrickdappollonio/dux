---
title: First run & what's new
description: The one-time welcome screen, the what's-new screen after an upgrade, how to reopen either on demand, and the two settings that turn the automatic ones off.
group: Getting started
order: 3
---

dux shows a screen on its own in two situations: when it is brand new to your machine,
and when you start a version you have not seen yet. A button closes each one, and you can
reopen either later. The terminal UI and the browser both show them.

## The welcome screen

The first launch of a fresh install opens a welcome screen before you ever see the
empty sidebar. It explains:

- What a project is: any git repo on this machine. dux leaves your checkout alone.
- What an agent is: a session on a project with its own git worktree and a branch-style
  name, so several agents can work in parallel without touching each other's files.
- What a provider is: whatever AI CLI you point it at. If a tool runs in a terminal, it
  can be a provider.
- That dux has two front ends, a terminal UI and a web UI, over the same projects,
  agents, worktrees and config, and how to start the web one.
- Where your config file lives, as the real path on *this* machine:
  `~/.config/dux/config.toml` on Linux, `~/.dux/config.toml` on macOS. dux writes that
  file with a comment on every setting, and those comments are the documentation.

Below that come the three steps to get going: add a project, create an agent, launch.
At the bottom of the terminal UI's screen, one button opens the project picker so you
can add your first project right there, and the other closes the screen. Next to them is
the address of [getdux.app](https://getdux.app); clicking it opens the site in your
browser and leaves the screen open. The frame names the key that closes the screen. In the
browser the buttons are **Visit the website**, which opens the site and closes the screen,
and **Add a project**, and the close button sits in the screen's corner.

Here it is in the terminal UI, with its rubber duck:

![The dux welcome screen in the terminal UI: a rubber duck drawn in braille dots on the left, the orientation text on the right explaining projects, agents and providers, an Add a project button beside a Close button and a link to getdux.app along the bottom, and the close key named on the frame itself.](/screens/tui-welcome-screen.png)

## What's new after an update

When dux starts and you are running a version whose screen you have not seen, you get a
**What's new** screen for the release you moved to. It shows that release's headline,
its opening paragraphs and the titles of its feature sections, and leaves out the GitHub
changelog and the installer instructions. **Open full notes** opens the full notes on GitHub
and closes the screen; **Close** just closes it.

The screen describes the version you are running. If you upgrade to a release while a
newer one is already published, you see the notes of the one you installed.

It appears whenever the running version *differs* from the last one you saw, so going
back to an older release shows that release's notes too.

> [!NOTE]
> A development build never shows the what's-new screen on its own, because there is no
> published release to describe. It still gets the first-run welcome.
>
> It also never records itself as the version you saw, so running a development build
> between two releases cannot swallow the next release's notes. If you open **What's
> new** yourself on one, dux shows the newest published release.

## Where the notes come from

dux fetches the matching release from GitHub's public API at launch. It needs no token
and no setting. The answer is cached next to your config for six hours, so relaunching
a dozen times in that window sends one request.

If the fetch cannot get through and dux has no saved copy of those notes, it shows
nothing and says nothing. A saved copy of the same version is shown instead, unless GitHub
answered that there is no such release, in which case nothing is shown. What
happens next depends on why the fetch failed:

- A failure that might clear up (offline, a timeout, a rate limit, a GitHub outage):
  dux does **not** record the version as seen, and shows the notes on a later launch
  that has a network. Starting dux on a plane does not cost you a release's notes.
- GitHub answers that there is no such release (normal for a locally built or
  unpublished binary): that answer cannot change, so dux records the version and stops
  asking.

## Opening either screen on demand

You can open both screens whenever you like:

- In the terminal UI, the command palette has `show-welcome-screen` and
  `show-release-notes`. Neither has a keybinding.
- In the browser (server mode), the cog menu has **Welcome screen…** and **What's new…**.

> [!NOTE]
> Both surfaces share one record of which version you have seen. Dismissing the
> what's-new screen in the terminal also dismisses it in the browser.

## Turning the automatic screens off

Both are opt-out, under `[ui]`, and both default to `false`, meaning both screens are
on:

```toml
[ui]
disable_automated_welcome_screen = false
disable_release_notes            = false
```

> [!IMPORTANT]
> Each setting suppresses only the **automatic** appearance.
> `disable_automated_welcome_screen` stops the first-run screen from showing itself.
> `disable_release_notes` stops the what's-new screen from showing itself **and** skips
> the launch-time fetch, so nothing touches the network at startup. Opening either
> screen yourself still works, and the release notes still fetch when you do.

Turning either one off still moves your seen-version marker forward. If you later set
`disable_release_notes` back to `false`, you get the notes of the *next* update only,
and none of the releases you skipped.

If you would rather not hand-edit the file, both live in the web UI's cog menu under
**Preferences…**, phrased the positive way round: *Show the welcome screen on a new
install* and *Show what's new after an update*.
