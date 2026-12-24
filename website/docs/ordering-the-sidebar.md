---
title: Ordering the sidebar
description: Sort agents and terminals by activity, name, or recency, or hand-place them by dragging with the mouse on either surface.
group: Guides
order: 12
---

The left sidebar holds every agent and every terminal. You have two ways to arrange
it: pick a sort mode and let dux keep the list in order, or place things by hand.

> [!NOTE]
> One sort control covers both kinds of row: whichever mode you pick applies to agents
> and terminals alike.

## The sidebar, top to bottom

Dormant agents fold away into a collapsible "Inactive" tail at the bottom.

- **Both surfaces:** one list, titled **Agents & Terminals**. Project and standalone
  terminals are rows of it, sorted together with the agents. An agent's own terminals are
  not rows: they dock under the agent in the center pane (see
  [Terminals beside their agent](#terminals-beside-their-agent), and in the browser
  [the terminal dock](/docs/web-workspace#the-terminal-dock)). An agent you stopped while
  one of its terminals keeps running stays in the list, out of the Inactive tail, until its
  last terminal ends, and terminals are never in the tail.
- **Every row** is two lines: the name, then who it belongs to and what it is doing: Needs
  you, Failed, Typing, Working or Idle. [Attention indicators](/docs/attention-indicators)
  says what each means.

The terminal UI looks like this (the `※` before a project name marks the project, and the
spinner glyph animates while an agent works):

![The terminal UI sidebar: three active agents, one of them running three tabs, and a collapsed Inactive tail.](/screens/tui-agent-list-two-line.png)

A project terminal's second line names its project. A standalone terminal has no owner, so
it names the directory it opened in instead, shortened with `~`. Whichever it
shows is what the sidebar search matches on.

A new terminal is named `Terminal 1`, `Terminal 2` and so on, counted among the terminals of
whatever it belongs to: an agent's first terminal is `Terminal 1` however many terminals are
open elsewhere, and the same goes for each project and for standalone terminals. It takes the
lowest number free there, so closing `Terminal 1` and opening another gives you `Terminal 1`
again.

Typing in the filter narrows the list to the rows that match, with the matching text
picked out.

![The same sidebar filtered by the word retry: only the two agents matching it remain.](/screens/tui-sidebar-search.png)

The search also finds an agent by its pull requests and by its repository, in the browser,
on a phone and in the terminal UI alike:

- **A number** such as `418` finds every agent with a pull request whose number starts with
  those digits, so the list narrows as you type. Plain digits still match names, branches and
  locations too. Put `#` in front (`#418`) to match pull request numbers only.
- **A pull request address** pasted from the browser, such as
  `https://github.com/acme/infra/pull/418` (a trailing `/files`, query string or comment
  anchor is fine), or the short form `acme/infra#418`, finds the agent with exactly that
  pull request.
- **A repository**: part of `owner/repo` (`infra`, `acme/`, `acme/infra`), or a repository
  address pasted from the browser, finds the agents working in that repository and the
  agents with a pull request from it.

Every pull request an agent has counts, including the ones hidden on the agent. When an
agent's name, branch, project or folder did not match and a pull request or a repository did,
its row grows one dimmer line that says what matched, with the matching text picked out:
`Pull request #418` (with `, hidden` when it is hidden on the agent, and `, and 1 more` when
several match), `Works in acme/infra`, or `Has a pull request from acme/infra`. A pull request
from another repository also names that repository, such as `Pull request #77 from acme/infra`.
When a repository matches, the agents working in it come first and the agents that only have a
pull request from it come after them. While a search has moved agents out of their usual order
like this, dragging or moving a row changes nothing and dux tells you why: clear the search
first, then reorder the list.

![The browser sidebar searched for #77: one agent is left, and a dimmer line under it reads Pull request #77 from acme/infra with the number lit.](/screens/sidebar-search-pull-request.png)

![The terminal UI sidebar searched for #77: one agent is left, and a dimmer third line in its row reads Pull request #77 from acme/infra with the number lit.](/screens/tui-sidebar-search-pull-request.png)

dux reads an agent's repository from its working copy's `origin` remote when dux starts, when
the agent is created and when its working copy is recreated, on any host and with the GitHub
integration on or off, as long as the address names a host and then exactly `owner/repo`, with
or without a trailing `.git`, in the `git@host:owner/repo` form or as an `ssh://`, `git://`,
`http://` or `https://` address. An `http://` or `https://` address that names a port, or an
address with more parts, such as a GitLab subgroup or a Bitbucket Server
`/scm/project/repo`, is not recognised, and dux.log says so for that agent. If
you point `origin` somewhere else while dux runs, the
search follows the next time dux checks the agent's pull requests on a GitHub host it may ask
about, and otherwise after a restart. Pull requests come from GitHub, so with the integration
off they are not searched. A standalone agent has neither.

The `✷` star means the same thing wherever you see it: this one lives in your own folder,
not in a working copy dux manages. A
[standalone agent](/docs/creating-agents#running-a-standalone-agent) wears
it over its folder and a standalone terminal wears it over its directory. Anything owned
keeps the `↳` arrow pointing at its owner.

![The terminal UI with a standalone agent selected: its row carries a star over the folder path, and the changes panel says the folder has no git repository.](/screens/tui-standalone-star.png)

## Sorting

On the web, use the **Sort** dropdown above the agent list. In the terminal UI, run the
`sort-agents` command from the command palette, which cycles the modes. The modes:

- **Active first**: anything working, waiting on you, or whose last turn failed and you have
  not looked at floats to the top, and everything else keeps its order. This is the
  default. The Inactive tail is ordered most recently active
  first.
- **Recently updated** and **Recently created**: newest at the top.
- **Name (A to Z)**: alphabetical by the agent's name, or by its branch when it has no name,
  or by its folder's name for a standalone agent.
- **Name (Z to A)**: the exact reverse. The terminal UI's cycle includes it; the web dropdown
  does not offer it, but shows it (checked) while the terminal UI has it set.
- **Manual**: your exact hand-placed order, left untouched by dux. The terminal UI's cycle
  does not include it, since it is what you get by placing a row by hand. The web dropdown
  lists it as **Manual order**. In manual order a new agent, or a new project or
  standalone terminal, is the first row of the list, and the rows already there keep their
  order below it. Starting a stopped agent moves nothing.

Terminals follow the same choice, on both surfaces, sorting among the agents. By name, a
terminal uses the name it was opened with (`Terminal 3`), never what is running in it, so a
program starting does not move the row. By activity, a terminal running something counts as
busy. By updated, its last output counts. In manual order it keeps the place you put it in
among the agents until dux restarts, and when the agent above it goes, it stays where it
was, under the agent before that one.

> [!NOTE]
> The web's cog menu also has **Sort agents by** (Recently updated, Created, Name). That is
> not a sort mode: it is a one-shot reorder that rewrites each project's hand-placed order
> once. It has no terminal UI counterpart.

## Hand-ordering

**Drag it, on either surface.** Grab a row with the mouse and drop it where you want,
in the browser or in the terminal UI. Agents move freely across projects, because the
order is one list rather than one list per project. A project or standalone terminal
can be dropped between agent rows, since it is a row of the same list.

In the terminal UI:

- The drag starts once you leave the row you pressed on, so an ordinary click still
  selects. It works only while the sidebar is expanded: the collapsed rail does not drag.
- A line marks the gap the row will drop into while you carry it.
- Release to drop it there; drop it back where it started and nothing happens.
- Dormant agents in the Inactive tail are not places to drop something, and neither is
  anything a search filter is currently hiding: the rows you can see are the rows you can
  drop onto. Rows the filter hides keep their places in the order underneath.
- The list does not scroll by itself when you carry a row to its top or bottom edge;
  scroll it with the wheel while you hold the row, if your terminal sends wheel events then.
- A key press stops the drag without moving anything; the footer shows the cancel key.

**In the terminal UI you can also move a row without a mouse.** The command palette
carries `move-agent-up`, `move-agent-down`, `move-agent-top`, and `move-agent-bottom`,
plus the matching `move-terminal-*` set. Each moves the selected row. The terminal
commands move a project or standalone terminal's row and refuse, saying so, when the
selected row is not one. The terminal commands appear once any terminal is open; the agent
ones are always there. An agent's own terminals are moved along its dock with
`move-tab-left` and `move-tab-right` instead.

**From the command line**, `dux agents move <agent> <to>` and
`dux terminals move <terminal> <to>` place a row of the sidebar, and
`dux agents sort <mode>` picks the sort. `dux projects move <project> <to>` places a
project among projects. A move switches the sort to **manual**, as dragging does; one
that changes nothing says so and leaves the sort alone. Positions count every row the
sidebar shows, with the agents that are not running counted in the Inactive group at
the bottom. `top` and `bottom` take the row as far as the sidebar can show it, so a
running agent sent to the bottom stops above the Inactive group; `up` and `down` move it
one place the sidebar can show, past the next row you see. A position the sidebar cannot
show the row at is refused, naming the positions it can.

> [!IMPORTANT]
> Dragging or moving a row switches the sort to **manual**, for the whole list, agents
> and terminals together, whichever surface you did it on. Otherwise a computed sort would snap your row straight back.
> Cycle the sort to "active first" to hand the arranging back to dux.

## What sticks around

Your **agent** order is saved. Quit dux, reopen it, and your agents come back in the
order you left them. So is the order of each agent's [provider tabs](/docs/agent-tabs#reordering-tabs).

Your **terminal** order is not, because terminals themselves do not survive a restart.
A terminal is a live shell; when dux stops, it is gone. In manual order a new terminal row
opens at the top of the list; under any other sort it opens after your agents, and the
sort decides from there. An agent's terminal dock starts in creation order until you
rearrange it.

## Terminals beside their agent

An agent's own terminals are not rows of the list: they dock under the agent in the center
pane, on both surfaces, each with a tab in the dock's strip, and the agent's row stands for
all of them. The browser's dock is described in [the terminal dock](/docs/web-workspace#the-terminal-dock);
this is the terminal UI's, where the tabs are numbered:

![The terminal UI with an agent on top of the center pane and its two terminals docked below it, each with a numbered tab, the agent | split | term control at the right of the dock's strip, and the list titled Agents & Terminals.](/screens/tui-terminal-dock.png)

Reorder them along the dock by dragging a tab with the mouse, on either surface, or in the
terminal UI with the `move-tab-left` and `move-tab-right` palette commands while the dock
has focus. The agent's first tab keeps its place as the tab that starts whatever order its
strip is in, and nothing about the dock's order is kept across a restart.

## Terminals with several tabs

A project or standalone terminal can hold more than one shell, each a tab of it. It stays
one entry of the list, named after its first tab, with the tab count on its second line
the way an agent row counts its tabs. It says Running while any of its tabs runs
something, and it keeps its place in the list whichever of its tabs close.

In the terminal UI, selecting the terminal shows its tabs in the same strip an agent's terminal
dock uses, and the same tab keys, switch-by-number keys and clicks move between them. The
terminal remembers the tab you looked at last.

![The terminal UI with a standalone terminal selected: the list row shows three tabs, and a strip of three numbered tabs sits above the terminal.](/screens/tui-terminal-row-tabs.png)

- **Add a tab** with the `add-terminal-tab` palette command, or `new-agent-tab` while the
  terminal is selected. It opens where the terminal's other tabs opened, and only in that
  terminal. A terminal takes as many tabs as an agent may (`agent_tabs_max` under `[ui]`);
  a full terminal refuses and says how to make room. `new-terminal-for-project` and
  `new-standalone-terminal` still open a new terminal.
- **Close one tab** with `close-tab` or the close key while the terminal is shown. It asks first
  and leaves its other tabs running; closing the last tab closes the terminal. A tab whose shell
  does not exit at once stays as **Closing** until it has, and the close key on it asks to
  force-stop it; see [A tab or terminal that is slow to close](/docs/agent-tabs#a-tab-or-terminal-that-is-slow-to-close).
- **Close the terminal with all its tabs** with `close-terminal-tabs`, or the delete key on
  it in the list, the way deleting an agent row deletes the whole agent. It asks once and says how
  many tabs will close, and force-stops any tab already closing.
- **Reorder the tabs** by dragging a tab, or with `move-tab-left` and `move-tab-right`.

![The terminal UI's Close Terminal Tabs confirmation for a standalone terminal with three tabs, naming the program still running in the third tab and offering to close all three.](/screens/tui-close-terminal-tabs.png)

![The terminal UI's Force-Stop Terminal confirmation for a terminal that is already closing, with Cancel focused beside Force-stop.](/screens/tui-force-stop-closing.png)

One device drives the whole terminal, whichever tab is showing: while another device drives it,
the take-over card covers every tab, and adding or moving a tab is refused with the name of
the device driving it.
