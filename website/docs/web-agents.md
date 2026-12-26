---
title: Agents from the browser
description: Create, fork, adopt, and manage agents in server mode, including starting from a pull request with no project chosen or in a worktree of your own, plus provider tabs, dormant tabs after a restart, notifications, and kill versus delete.
group: Web UI
order: 64
---

The whole agent lifecycle runs from the browser: spin one up (in a worktree and branch dux
manages, in a worktree you made yourself, or standalone in a folder you already have),
fork it, adopt an orphaned worktree, retarget its provider, and tear it down. This page is the click-by-click version;
the concepts behind projects, agents, and providers are in
[Creating agents](/docs/creating-agents).

## Adding a project

> [!IMPORTANT]
> The **Add project** dialog browses the **server's** own disk, not your laptop's, starting
> from its configured start directory, normally the server's home directory.

Repositories carry a small "git" badge. Pick one, give it an optional name, and dux may
show a pre-flight step first:

- **Not on its default branch.** dux offers to check the default branch out before adding.
  Leave the box ticked and new agents branch from the default branch; untick it and your
  folder stays where it is, and new agents branch from the branch it is on. The dialog names
  the branch either way.
- **No commits yet** (a fresh `git init`). dux offers to make the initial commit for you. If
  git on the server cannot work out an identity for that commit, dux fills in
  `dux@localhost` as the address so the add still succeeds; see
  [the workspace page](/docs/web-workspace) for what it keeps and what it fills in.
- **Not a repository at all.** dux offers to initialize one, as described next.
- **Inside another repository.** dux refuses and names the repository's root: add that
  repository instead.

The confirm button's label adapts to whichever applies.

A project's `⋯` menu carries everything you can do with it:

- **Start an agent**, plain or from a pull request.
- **Worktrees and terminals:** manage its worktrees, open a terminal at its root.
- **Branches:** pull it, check out its default branch, change its base branch.
- **Info and settings:** see its info, change its settings, read the startup-command logs of
  all its agents.
- **Leave:** delete or remove it.

Every project, including one with no agents yet, is in **Projects…** in the app menu; see
[the workspace page](/docs/web-workspace#managing-projects).

### Starting from an empty folder

**Initialize a repository…**, next to **Add project…** in the same menus, is for a folder
that is not a git repository yet. The dialog says what it will do: pick an existing folder
or create a new one with the new-folder control, then choose **Use this folder**.

dux then:

- runs `git init` in it;
- seeds a starter `.gitignore` covering the kinds of project it recognises in the folder (the
  dialog lists them, and leaves that out when none apply);
- makes an *empty* initial commit.

Your existing files are left alone and stay untracked, so nothing is committed on your
behalf. Picking a plain folder in **Add project…** offers the same step.

### Starting from a remote instead

**Clone a repository…**, next to **Add project…** in the same menus, takes a git address
(or a short `owner/repo`, or a GitHub page pasted from your browser) rather than a folder. It asks for three things:

- the address;
- the destination folder (filled in from the address until you edit it);
- the first agent's name, with the same random-name box as **New agent**.

Press **Clone** and the dialog closes. Progress rides a toast, and the new agent is selected
when it shows up.

If dux can tell straight away that something is wrong, the dialog stays open with the reason
so you can fix it without retyping:

- no address;
- an agent name with characters a branch cannot hold;
- a destination that is not a full path, or whose parent folder does not exist;
- a folder that is already a project.

Everything else, including what each failure leaves on disk, is in
[Creating agents](/docs/creating-agents#cloning-a-repository).

## Creating an agent

Two doors, differing in what you start from.

**The launcher** is the split button at the bottom of the sidebar (and along the bottom
of the mobile hub). Its big half, **New agent…**, opens the project picker described
below. The small **▾** beside it opens a menu of every other way to start, each entry
with a sentence saying what it does:

- **Agents:** an agent from a pull request (when `gh` is available), one from an existing worktree, or a
  standalone agent, which works right in a folder and edits the files there, with no branch
  and no copy.
- **Terminals:** a terminal in an agent's copy of the code, or a standalone one in your
  home folder (that one opens right away).
- **Projects:** add one that is already on the server, clone one, or initialize one.

![The launcher at the bottom of the sidebar with its menu open above it: Agents, Terminals and Projects groups, each entry an icon, a title and a sentence saying what it does.](/screens/launcher-menu.png)

On a phone the menu opens as a sheet from the bottom of the screen with the same list.

![The same menu on a phone, as a sheet over the agents list: all three groups in full, from New agent from PR down to Initialize a repository.](/screens/phone-new-sheet.png)

> [!TIP]
> Use the launcher when you have not picked a project yet. It is the only place to start
> from a pull request before choosing a project.

With no projects yet, the menu puts **Projects** first and says so: add one, then start
agents on it. The entries that need a project stay in view but greyed out, while the
standalone agent and the standalone terminal still work.

With the sidebar collapsed the launcher is a bare **+**, and it opens **Start something
new**: the same choices, **New agent** included, as one dialog.

![The Start something new dialog: Agents, Terminals and Projects groups, each row an icon, a title and a sentence saying what it makes.](/screens/new-dialog.png)

A plain new agent starts by asking which project it belongs to. If the answer is "none",
the bottom of that project list has two ways out, each with the same sentence the
launcher's menu gives it: **Add a new project…**, for a git repository already on this
computer, and **Add standalone agent…**, an agent that works right in a folder and edits
the files there. That one swaps the list for the name box a
[standalone agent](/docs/creating-agents#running-a-standalone-agent)
starts from: give it a name, or tick its pet-name checkbox for a generated one, and dux
makes a new folder for it, or go on from there to a folder you already have.

![The New agent project picker: a search field over the projects, each with its agent count, and Add a new project and Add standalone agent side by side at the bottom, each with a sentence under its title saying what it does.](/screens/new-agent-picker.png)

**New agent from existing worktree…**, also in the launcher's menu, picks a project and then
opens that project's worktree manager, described below, so you can bring an orphaned worktree
back as an agent or start one in a worktree you made yourself.

### Starting from a pull request, with no project

Pick **New agent from PR…** in the launcher's menu and its own dialog opens with the reference
field first. **No project is chosen and none is asked for.** Paste a PR link (or
`owner/repo#123`, or a bare `owner/repo`) and dux compares the repository it names against
every project you have:

![The New agent from PR dialog with a pull request reference typed into its first field.](/screens/new-agent-from-pr-dialog.png)

- **One project is a checkout of that repository** and dux goes straight on to resolve the
  pull request.
- **Two or more are** and dux shows you just those and asks which.
- **None is**, and the reference names a repository and a pull request number on a host
  `gh` is signed in to. dux looks the pull request up and shows it, with its title and
  branch, and offers to clone the repository, add it as a project and start the agent on
  the pull request in one go.
  - If the folder it would clone into already holds a checkout of that repository, it offers
    to add that folder as a project instead, with no second download.
  - The folder and the agent name are editable, and **Choose an existing project** keeps the
    old path.
  - When the agent would need a review copy, the offer says so, with the same warning and
    unticked **Create a review copy** box as in a project, and asks before cloning or adding.
  - A reference without a number, or one `gh` cannot look up, gets the project picker with
    the repository named.

> [!IMPORTANT]
> The clone is the same one as **Clone a repository…** (see
> [Starting from a remote instead](#starting-from-a-remote-instead)). It uses the git
> protocol `gh` is set to for that host and never prompts for a password.
>
> Over SSH, connect to the host once in a terminal first (`ssh -T git@<host>`), or the clone
> cannot trust it.

A number on its own (`#123` or `123`) is the one form this door cannot take, since it does
not say which repository it belongs to. dux refuses it and points you at "choose an existing
project" under the field, which switches to the project-first mode below and brings anything
you typed with it.

The full list of accepted spellings, and what happens to projects dux cannot compare, is in
[Creating agents](/docs/creating-agents).

### Starting from a project

The **New agent** dialog, reached from a project's `⋯` menu, skips the resolution step: the
project is already chosen, so **New agent from PR…** here takes a reference scoped to that
project and a bare `123` is meaningful.

![The New agent dialog with a branch name typed, ready to create the worktree and launch the agent.](/screens/new-agent-dialog.png)

- **New agent…** creates a fresh git worktree and branch and launches the agent. The branch
  name is optional; leave it blank and dux generates a pet name.
- **New agent from PR…** fetches a pull request's head branch into a new worktree. Give it
  a PR URL, `#123`, or just `123`. It appears only when GitHub integration and the `gh` CLI
  are available.
- **Worktrees…** opens that project's worktree manager, below.

**Fork agent…**, in an existing agent's `⋯` menu, opens the New agent dialog locked to fork
mode and copies that agent's current files into a new worktree and branch.

Whichever way you create an agent, it launches immediately. The name input sanitizes itself
to valid branch characters as you type.

### The worktree manager

**Worktrees…** lists every git worktree the project has, whoever made it, each with its
branch and its path on disk. It sorts them into groups:

- **The worktrees dux made that no agent holds** come first, with no heading, and a
  warning when one holds uncommitted changes. Pick one and it becomes a live agent again
  on its existing branch, which is how you reclaim work a deleted agent left behind. One
  you cannot start an agent in but can remove follows them, saying why: it lies under the
  project's former name after a rename, or its folder is gone, say because the disk it is on
  is not mounted.
- **Your own worktrees** are the ones you made with `git worktree add`; see
  [a worktree of your own](/docs/creating-agents#a-worktree-of-your-own). Pick one and the
  agent starts right in it, as it is. dux never removes one, so they have no `⋯` menu, and
  a row you cannot start an agent in, say because an agent already works there or its
  folder is gone, says why under it.
- **dux cannot tell who made these** holds the worktrees that could be yours or dux's (see
  [a worktree dux cannot tell who made](/docs/creating-agents#a-worktree-dux-cannot-tell-who-made)),
  each saying why dux cannot tell. dux starts no agent in one; its `⋯` menu has **Copy path**
  and, while nothing is using it, **Delete worktree…** for one in dux's own folder for the
  project, or anywhere in dux's directory once its folder is gone. Deleting any worktree whose
  folder is gone, dux's own included, only deletes git's own entry for it and keeps its
  branch.
- **Already has an agent**, **In use**, **Made by dux, not removed here**, **Being removed**
  and **Left over after a delete** follow, described below.

![The Worktrees dialog for demo-api: Your own worktrees, with retry-budget in it, above the worktrees an agent already works in, each with its branch and path.](/screens/worktree-manager-dialog.png)

Pick one of your own and the dialog fills the name box from its folder and shows a yellow
caution: the worktree and its branch are yours and dux will not remove them, anything else
working in that folder would clash with the agent, and, when the project has a startup
command, dux will not run it there. **Create agent** starts it.

![The Worktrees dialog with retry-budget picked under Your own worktrees: its name in the Display name box and the yellow caution under it, which ends by saying dux does not run the project's startup command in the worktree.](/screens/worktree-own-agent-caution.png)

The worktrees dux made sit in one of these states:

- **Unused.** It carries a `⋯` menu with **Delete worktree…**.
- **Has an agent.** The row names that agent and offers no delete. Delete the agent instead.
- **Being removed.** A worktree whose agent you just deleted is listed here until its removal
  finishes, with no delete of its own: it is already going.
- **Not removed here.** dux made it for another project of the same repository, and that
  project's manager removes it, or it lies outside dux's `worktrees/` directory, where dux
  removes nothing. The row says which, and its `⋯` menu has only **Copy path**.
- **In use.** Something is still using it but no agent is on it, and the row says what: an
  agent being created there, a terminal open in it, the CLI of an agent you just deleted with
  its worktree kept (still stopping), or a standalone agent whose folder is the worktree or
  anywhere inside it. It cannot be deleted from the manager until that has gone.
- **Left over after a delete.** A folder git let go of when its worktree was deleted, but
  that dux could not delete because something kept writing into it. The row names the
  branches dux kept because of it. Its `⋯` menu has **Copy path** and **Delete folder…**
  (absent while something is using the folder). See
  [When something keeps writing into the worktree](#when-something-keeps-writing-into-the-worktree).

**Delete worktree…** removes the directory from disk after a confirmation naming the branch
and the full path. That confirmation carries an **Also delete the branch** checkbox, ticked
by default, because a branch left behind stops a later agent from being created under that
name.

- Untick it and dux removes the working directory only.
- A worktree that is not on a branch has no branch to offer, so the checkbox does not appear.
- A worktree dux cannot tell who made has no checkbox either: its branch always stays,
  because dux deletes only branches it knows it created. Its confirmation says dux cannot
  tell who made it and how many uncommitted files go with it.
- If git refuses the branch deletion (it is checked out somewhere else, say), the worktree
  still goes and dux tells you the branch survived and quotes git's reason.

The manager checks again at the moment you confirm:

- A worktree an agent took in the meantime, or one an agent is being created on, is refused.
- A removal that finds work still running in the worktree waits for it the same way an agent
  delete does.
- A removal that finds a program dux started elsewhere working in the worktree (a terminal
  you `cd`'d there, a helper of another agent's CLI) asks whether to stop it and delete the
  worktree, or keep the worktree, as an agent delete does.
- A standalone agent inside a worktree keeps that worktree for as long as the agent exists,
  because dux never removes a folder you chose for a standalone agent. Delete that agent, or
  move its folder out, first. The same holds when you delete the worktree's own agent with the worktree box
  ticked: the worktree is kept and dux names the standalone agent.
- Once a removal of a folder has begun, nothing new starts in it or in any folder inside it:
  a new agent, a standalone agent, a relaunch, a terminal or a project added there is refused
  and says why.
- A worktree that holds a dux project's repository is never removed.
- A worktree with another filesystem mounted at or inside it is never removed, because git
  would delete everything on it: dux names the mount and says to unmount it and try again.
  When dux cannot tell whether something is mounted there, it refuses too, and says what
  stopped it from checking.
  Deleting an agent and removing a project refuse the same way.

> [!TIP]
> This is where you remove the branch of a worktree that has no agent. For a worktree that
> does have one, use its agent's own delete dialog; see
> [Kill versus delete](#kill-versus-delete). Once a worktree is gone neither surface can reach
> its branch, and `git branch -D` is the way.

The terminal UI has the same manager, as the `manage-worktrees` palette command, and both
drive the same rules. It lists your own worktrees in a group of their own too: pick one an
agent can start in for **New agent in this worktree…** or **Copy path**, and nothing there
removes it. Its `new-agent-from-worktree` palette command starts an agent in any worktree
one can start in.

## Managing an agent

An agent's `⋯` menu is where the rest lives. It opens with the **Input** group (**Attach a
file…**, the typing-surface switch, and on a computer the terminal-keys row), which is the same
group the pane's own `⋯` carries. The agent's actions sit below it, each group under its own
heading: **Tabs and project**, **Running**, **Agent**, **Startup**, **Worktree** and **Remove**. A standalone agent has no project, no startup command and no worktree, so its groups read **Tabs**, **Running**, **Agent**, **Folder** and **Remove**:

- **Rename agent…** renames it, and its git branch too if you tick the box, as in the
  terminal UI. An agent in a worktree you made has no such box: its branch stays. See [renaming an agent](/docs/creating-agents#renaming-an-agent).
- **Change agent provider…** and **Force recreate agent…**, covered below.
- **Pull requests…**, which lists the agent's pull requests and lets you attach, hide,
  detach and reorder them; see [the Pull requests dialog](/docs/web-git#the-pull-requests-dialog).
- **New agent tab…**, **New terminal tab in the worktree** (or **in the folder**, for a
  standalone agent), and **Detach agent…** (only while something is running).
- **Agent info…**, **Open editor here** or **in new tab**, and **Copy local path**.
- **Held-back variables…**, which names, for each running tab, the environment variables
  dux kept from the agent's CLI, never their values; see
  [which variables an agent inherits](/docs/configuration#which-variables-an-agent-inherits).
- **Recreate working copy…**, which only appears when the worktree of an agent dux manages
  has gone missing and dux has not found a folder at its path since that it cannot confirm
  is the one it made; then **Agent info…** says why it is not offered. A standalone agent, and an agent in a worktree
  you made, never get it.
- The **auto-reopen** toggle, and **Delete agent…**.

These entries are about a project's branch, so a standalone agent does not get them at all.
An agent in a worktree you made has them all:

- **Fork agent…**.
- The project's environment, [startup command](/docs/startup-commands), **Rerun startup
  command** and **Startup command logs…**.

![An agent's menu open beside its sidebar row, whose badge counts three pull requests: an Input group with Attach a file and Use virtual input at the top, then a Pane group with Select text, then the Tabs and project, Running, Agent, Startup, Worktree and Remove groups, each under its own heading.](/screens/agent-session-menu.png)

**Change provider** and **Force recreate** are the two knobs around resume:

- **Change agent provider…** swaps which CLI the agent runs, taking effect the next time that
  tab launches; a running session is left alone. That launch follows the usual
  per-provider resume rule (see [how resume works](/docs/agent-tabs#how-resume-works)).
  A tab of a CLI whose conversations dux tracks keeps its own conversation for each
  provider, so switching a tab to another provider and back reopens the one it had.
- **Force recreate agent…** is the explicit "start clean, abandon the conversation" button.

## Provider tabs

An agent can run more than one provider session in its single shared worktree, as **tabs**.
With two or more (or two or more [docked terminals](/docs/web-workspace#the-terminal-dock)),
a strip of pills appears atop the terminal, each a live provider session against the same
files. On a computer, **New tab…** in the agent's header opens a small dialog that adds
a tab on the default provider or a new terminal, whether or not the strip is showing.

- **Add** one with the split **+** button: the main button uses the project's default
  provider, the caret lets you pick.
- **Switch** with a click.
- **Reorder** by dragging a pill along the strip, or with a press and hold on a touch
  screen. New tabs join at the right-hand end, and the order is kept across restarts.
- **Retarget or close** from a pill's `⋯` menu. Closing the tab you are looking at lands
  you on the tab to its right, or the one to its left when it was the last. A tab whose
  program does not exit at once stays as **Closing** until it has; see
  [A tab or terminal that is slow to close](/docs/agent-tabs#a-tab-or-terminal-that-is-slow-to-close).
- **Make first tab** from the `⋯` menu of any tab that is not already first moves the pin
  to it. Nothing restarts, and a stopped tab on screen keeps its **Start session** card;
  after that it starts like any first tab, when you click its pill or the agent opens on it.

There is no privileged "main" tab. The agent's first tab wears a small pin while there are
two or more tabs: opening a stopped agent starts it only when it was the tab last on screen,
wherever you drag it.
Closing it hands its place to the leftmost remaining tab, and only an agent's very last tab
refuses to close (detach the agent instead).

Resume is automatic, never a toggle. A tab of a CLI whose conversations dux tracks reopens
its own conversation, and a stopped one offers **Start a new conversation** in its `⋯`
menu. A command whose conversations dux does not track, such as one of your own, resumes
per provider and per folder: tabs of two different commands can both resume side by side,
while of two tabs of the same one only the first one up resumes. The full model, including closing
a tab and the per-agent tab cap, is in [Agent tabs](/docs/agent-tabs).

### Dormant tabs after a restart

When the server restarts, an agent's tabs come back **dormant**, with no process behind
them. With `auto_reopen_agents` on, the tabs that were running when dux stopped or crashed
start again by themselves instead, while a tab you stopped, or whose program exited
cleanly, stays stopped; see
[auto-reopening agents on startup](/docs/creating-agents#auto-reopening-agents-on-startup).
A dormant tab waits like this:

- **An extra tab** shows a card saying it is not running, with a **Start session** button,
  and nothing launches until you ask.
- **The agent's first tab** is the exception: selecting the agent starts it, because asking
  for the agent is asking for that tab. Not while one of the agent's terminals is running,
  though: then it opens on that terminal with a **Start** button, since an agent stopped
  with its terminals left going was stopped on purpose.
- **A tab whose last run ended badly** (it failed to launch, or the provider exited with an
  error) waits for you too, first tab included. It shows the same card, and only **Start
  session** retries it. A tab whose own conversation could not be reopened, or is open in
  another tab, offers **Try again** and **Start a new conversation** instead, and **Go to
  that tab** when another tab has it. That way a tab that cannot come up does
  not relaunch every time you open the agent.

Starting a dormant tab picks up that provider's conversation the same way any launch does;
see [how resume works](/docs/agent-tabs#how-resume-works). To reach an older conversation,
use the provider's own history command.

## Attention and notifications

When an agent needs you (a question, a permission prompt, a turn that finished while you
were elsewhere), its sidebar icon turns cyan and pulses, its tab-strip pill gains a small
cyan dot, the browser tab title gains a count like `(2) dux`, and the favicon grows a small
blinking cyan dot. A failed turn does the same in red. The sidebar icon is the tool's own
mark when dux recognises the program the provider runs, and the robot otherwise. The
states, what clears each one, and the settings are in
[Attention indicators](/docs/attention-indicators).

Server mode can also turn an agent's own desktop-notification requests into a browser
notification, when its CLI sends one:

- It is off until you turn it on, and dux never asks the browser for permission by itself. Open **Preferences…** from the cog menu, use
  **Enable browser notifications** under **Attention and messages** once, and grant permission.
- It fires only while the dux browser window is hidden or unfocused, and only for the agent
  whose view you have open.
- It is governed by the `web_notifications` capability, detailed in
  [Terminal capabilities](/docs/terminal-capabilities#browser-notifications-web-ui).

> [!WARNING]
> Browsers only allow the notification-permission prompt on secure origins, meaning HTTPS or
> `localhost`. Over a plain-HTTP Tailscale or LAN URL, **Enable browser notifications** can
> be silently blocked before it ever shows a prompt. Loopback access or a TLS-terminating
> proxy gets you a working prompt.

## Kill versus delete

**Kill (detach)** stops the running session but keeps the agent and its worktree in a
detached, reopenable state. **Delete** removes the agent from dux entirely.

### The Task Manager

The **Task Manager**, in the app menu behind the cog button, lists every running agent tab
and every terminal (companion, project and standalone), with its CPU, memory, and process
count. Expand any row to see the child processes underneath. It also shows a row for dux
itself and a total. CPU is a share of the whole machine: 100% means every core dux can use
is fully busy (under a CPU limit, such as a container's, those are the cores it was given),
and a figure above zero but too small to show reads `<0.1%`. Under a fractional limit
(1.5 cores, say) dux counts whole cores, so a figure can read past 100%. A name too long for its row is
shortened with an ellipsis: hover it,
move keyboard focus onto it, or tap it to read the whole name.

- It stops rows one by one, or all at once. Every stop confirms first.
- Everything it stops, it stops **immediately**, with no shutdown wait, and each
  confirmation says so: it is the surface you reach for when the machine is already in
  trouble. **Detach agent…** is the polite alternative.
- **Force stop** on an agent's first row ends the agent and every tab it is running, the
  tabs you already closed that are still closing included; on an extra tab it closes the
  tab; on a terminal it destroys the terminal. A tab or terminal that is closing is not
  listed (see [A tab or terminal that is slow to close](/docs/agent-tabs#a-tab-or-terminal-that-is-slow-to-close)).
- **Force stop everything…** does the same to every agent and terminal in one go, except
  the ones whose own **Force stop** is disabled on this device: another device is driving
  them, their take-over card is up on this device, or this device is still connecting to
  them. It names those and leaves them running, saying why. An agent or terminal that
  nobody is driving and that is not open on this device is stopped like the rest.
  Both confirmations say so before you commit. When every running agent and terminal is
  one of those, the button is disabled and says why.

> [!WARNING]
> Terminals, unlike agents, are **destroyed** when killed, not detached.

### Detaching an agent

**Detach agent…** in the agent's `⋯` menu is the polite alternative to Force stop. You do not
have to be inside the agent's own CLI to use it. It asks every process the agent is running
to shut down, the same way closing dux does:

1. A polite signal first.
2. A wait.
3. A force-close for anything still there.

The agent stays in your list as **Detached** and you can resume it later. The terminal UI
reaches the same action with the `detach-agent` palette command on the selected agent.

- The entry only appears while the agent has something running, and it always confirms first.
  In the terminal UI, `detach-agent` on an agent that no longer runs, for example one that was
  running when dux last exited, asks nothing: it keeps the agent's tabs from coming back when
  dux starts again, stops a start of them that is still waiting, and says which it did.
- The confirmation names the wait, which is the top-level `shutdown_timeout_seconds` in your
  `config.toml` (30 seconds by default, and not the same key as the one under `[server]`).
- It also says how many of the agent's tabs stop together when it has more than one running.
- Afterwards dux says which way it went: that the agent shut down and is detached, or that it
  did not exit in time and was force-closed.

> [!CAUTION]
> Detaching interrupts work in progress. A CLI part-way through an edit or a command is
> given the shutdown grace to finish and then killed, so anything it had not written out is
> lost. There is no undo; you can start the agent again, but not the run you stopped.

### Deleting an agent

**Delete agent…** is the one destructive per-agent action dux tints red, and it always
confirms first. The confirmation includes an unchecked box that also deletes the git
worktree, so by default your worktree survives a delete.

An agent in a worktree you made gets no box at all: its dialog says the worktree and its
branch stay as they are, because dux never removes either.

![The Delete agent dialog for retry-budget, an agent in a worktree of your own: no checkboxes, only the line that its worktree and its branch stay as they are, with Cancel and Delete.](/screens/delete-agent-own-worktree.png)

Everything below is about the worktrees dux made.

Tick it and the branch boxes appear. They only appear then because git will not delete a
branch that is still checked out in a worktree, so with the worktree staying there is nothing
to offer. dux keeps a list of every branch the agent's worktree has been on, including one
it only passed through between two of dux's checks, so the dialog can offer all of them:

- **"Also delete the branch …"** names the branch the worktree is on now.
- **"Also delete the other branches this agent was on: …"** names every other branch the
  worktree has been on that still exists, except the project's own. It appears only when there is at least one.

Ticking the worktree box also shows how many files in the worktree are not committed, such
as "3 files in … aren't committed and will be deleted". Modified, staged, deleted, renamed
and untracked files all count; files your `.gitignore` ignores do not. While git is still
being asked the line says "Looking for uncommitted files in …", and when git could not look
it says so and asks you to check the worktree yourself. When dux has found a folder at the
worktree's path that it cannot confirm is the one it made, it does not look in that folder,
and the line says so and that deleting the agent leaves the folder as it is. With every file
committed, or the worktree folder already gone, there is no line at all.

> [!WARNING]
> No unpushed commits does not mean nothing is lost. Removing the worktree deletes every
> uncommitted file in it, untracked ones included, and nothing can bring them back.

dux starts reading the branches from git as soon as the dialog opens, so the answer is
usually in by the time you tick the worktree box. Until it is, the dialog says "Looking for
unpushed work on the branches…" (the browser shows the first box disabled; the terminal UI
shows no branch box yet). Once git answers, the dialog says whether deleting the branches it
offers would lose work that exists nowhere else, such as "No unpushed work on …" or "2 commits
on … aren't pushed anywhere", naming up to two branches and counting them past that. An
answer that loses nothing is shown in grey, and one that would lose commits in yellow with a
warning sign; either way it stays on screen. Press **Delete** before git has answered, or
after git could not be asked, and every branch is kept. When git could not be asked, or could not count the commits, the
dialog says why; cancel and open it again to retry. A box whose commits git could not count
is disabled and unticked, so its branches are kept.

Where each box starts depends on whether dux can prove the branch is its own:

- **The first box is ticked** for the branch dux created for the agent, and for a branch the
  agent switched onto that git shows was created after the agent started. It is **unticked**
  for a branch that already existed, came with an adopted worktree, or whose age git cannot
  tell, with a line saying which.
- **The second box is ticked** only when every branch in it is one dux created for this agent.
  Any other branch leaves it unticked, and the line under it names the ones dux cannot vouch
  for. A branch created after the agent started is one of those: dux did not make it, and
  the agent itself or something else working in the repository may have.

Under the boxes one line says what deleting the branches ticked right now loses: their commits
on no remote and no local branch that stays. In a repository with no remote, the line says so
too. This line is separate from what git found above the boxes. The line changes as you tick, and with both boxes
ticked it counts everything the two hold together, which can be more than either box alone.
When deleting them loses no commit there is no line at all. Ticking a box is the only way to
remove such a branch from dux once its worktree is gone.

What dux deletes, and what it never does:

- **Only what the dialog showed.** Each branch is deleted only while it still points at the
  commit the dialog counted. One that moved since is kept, and dux says so. A branch dux
  noticed only after the dialog opened is kept too.
- **Never the project's own branch**, and never a branch another worktree has checked out. The
  dialog names a project branch the agent was on as kept and does not offer it.
- **Never a different branch under an old name.** If the agent was once on `spike` and a
  different `spike` exists now, the dialog does not offer it, and the message after the delete
  says it was kept because a different branch now has that name. When git no longer keeps the
  record that would say, a branch that still builds on where the agent left it (the agent's
  commits are still in it, perhaps with more on top) counts as the same one; anything else is kept, with the reason that dux cannot confirm it.
  So a branch dux could not fingerprint that was later rewritten (rebased or amended) is kept
  and named as one dux cannot confirm.
- **Git refuses to delete a branch dux tried to remove:** dux says which branch is still
  there and why, and never reports a deletion that did not happen.
- **After the delete**, the message names every branch that was kept, each with its own
  reason and the `git branch -D` command to remove it yourself.

> [!IMPORTANT]
> Deleting a project, and any delete where nobody was asked (the command line with no
> branch flag, say), removes only the branch dux created for the agent, and only while dux
> can prove the branch under that name is still the one it made. Every other branch the
> worktree was on is kept and named. dux's own renames of the branch are followed; a branch
> you rename yourself and then recreate under the old name is not dux's.

### When somebody else is connected

Some changes end terminals, and somebody else may be using one: another browser tab, a
phone, or the terminal app. dux refuses these while another device is driving what they
would end, or was driving it and being looked at when its connection dropped a moment ago
and nobody has driven it since:

- deleting an agent, detaching it, force-stopping it, restarting it from scratch;
- stopping or closing a tab, closing a terminal;
- removing a project, recreating a working copy with its tabs restarted;
- starting an agent that would stop another agent already working in the same worktree.

An agent's tabs and terminals count as one thing here. Closing or stopping one of an
agent's tabs, or closing one of its terminals, is refused over anyone in the way of any of
that agent's tabs or terminals, not only the one being closed, and the dialog names them
with the same option to go ahead anyway. A project or standalone terminal counts with the
other tabs, and on its own when it has only one.

A device that only has the take-over card up sees nothing of the terminal and cannot type
into it, so it is never in the way and never named: the device driving an agent deletes it
even while a second computer has the same agent open under the card.

The refusal says who, and changes nothing. It gives:

- the device;
- the address it connects from (marked unverified when dux cannot vouch for it);
- whether they are typing in it, or lost their connection while looking at it;
- which tab or terminal.

The delete, detach, force stop, force recreate, stop tab, close tab, close terminal, recreate
working copy and project dialogs say it in place, on both the browser and the terminal app,
and so do the browser's Force stop everything and the terminal app's Kill Running. In that
dialog:

1. The dialog stays open and lists everybody in the way.
2. Focus moves back to Cancel.
3. The button becomes **Delete anyway** (or **Detach anyway**, **Close tab anyway**, and so
   on). Pressing it goes ahead over exactly the people listed.
4. Cancel or Escape changes nothing.

Some details:

- If another device drives the agent by then (it took the agent over, or somebody listed
  as having lost their connection is back and driving), nothing happens and you are told
  who drives it. If somebody new lost their connection while driving it in the meantime,
  nothing happens and the dialog lists everybody again. Either way you never cut off
  someone you were not shown.
- A double click on the first button never presses the one that replaces it: the override
  takes its own click.
- In the terminal app the list also follows people coming into the way and leaving it while
  the dialog is open.
- Quitting the terminal app while somebody else is driving one of its terminals, or lost
  their connection while driving one, asks the same way, with **Quit anyway**.
- Only the connection asking is left out. The browser tab you are using is never in its own
  way, and neither is the terminal app deleting the agent it shows, but a second tab on the
  same computer that drives the agent counts like any other device.
- The terminal app counts as connected to exactly the terminals it is drawing and driving:
  an agent that is selected but not on screen, because a diff fills the center pane,
  protects nothing, and neither does one under its take-over card.

> [!IMPORTANT]
> **A phone in your pocket still counts.** When a browser tab was driving and showing a
> terminal and that terminal's connection is lost rather than closed (the screen locked, the
> network dropped), the tab keeps counting as connected for `presence_grace_seconds` under `[server]` (300
> seconds by default), counted from the last moment it was on screen.
>
> It stops counting at once when the tab closes the terminal on purpose (you close the tab,
> navigate away, or open another agent or terminal in it), when it signs out, when it is
> back (from then on it counts only while it drives), or when somebody goes ahead anyway.
> It also stops counting for good once any device drives the agent, so a phone you lost
> under the couch never holds up the computer that pressed **Take over**: back again, it
> finds the take-over card. A driving device that was not showing the terminal stops
> counting once it has been silent for 75 seconds.

### What a delete with the worktree waits for

With the worktree box ticked, dux removes nothing until everything it started for that agent
has stopped:

- every tab;
- every terminal you opened on it;
- a startup command that is still running;
- anything any of them left running in the background, such as a dev server, a job started
  with `&`, or a `nohup`ed or disowned command.

Each is asked to exit, given the same shutdown grace as a quit (`shutdown_timeout_seconds`),
and killed if it is still there. A tab or terminal you had already closed that is still
closing is force-stopped at once, and so it is when you delete the agent without its
worktree. The agent leaves the list at once; the removal finishes in the background and
reports when it is done.

It also waits for dux's own work in that worktree: a pull, a push, a commit, a branch rename,
a recreate of the working copy or a save from the editor still running there is allowed to
finish, and the status says what it is waiting for. A branch renamed while the delete waited
is removed under its new name.

From the moment you confirm, nothing new can start in that worktree: a save, a dropped file,
a pull or a new agent there is refused, and says why.

> [!WARNING]
> Ticking the box ends processes you may have started yourself in that agent's terminals,
> background jobs included, because the folder they work in is about to be deleted. Closing
> a terminal on its own still behaves like closing a terminal window: a disowned or
> `nohup`ed job keeps running.

When it cannot finish cleanly:

- **The work does not finish in time.** After `removal_wait_seconds` in your `config.toml`
  (120 seconds by default), dux keeps the worktree and tells you so. Remove it later from the
  worktree manager.
- **Something refuses to stop even when killed.** dux keeps the worktree untouched and names
  the processes, so you can stop them and remove the worktree from the worktree manager.
- **A program dux started somewhere else is working in it.** A project or standalone
  terminal whose shell you `cd`'d into the worktree, or a helper another agent's CLI started
  there (OpenCode's shared background service does this), is never ended without asking.
  The agent is deleted, the worktree stays for now, and dux asks: it names each program,
  its process id, and the agent or terminal it runs under; a shell you `cd`'d there and
  the program it is running are named as two. **Stop and delete** looks again at what
  stands in the worktree and asks only the named programs it still finds there to exit
  (SIGTERM), waits up to `stop_programs_wait_seconds` in your `config.toml` (5 seconds by
  default, `0` to force them at once), force-stops (SIGKILL) any still running, and then
  removes the worktree, with its branch when your delete asked for that. The button spins
  until it is done. When another device is driving the agent or terminal a named program
  runs under, the stop is refused and names that device: take the row over first. When a
  device lost its connection while driving it a moment ago, the dialog names it and
  **Stop and delete anyway** goes ahead over exactly the devices it named. **Keep the
  worktree** stops nothing and leaves it for the worktree manager, and says so when the
  worktree has already gone.

  ![The question after deleting an agent whose worktree programs still stand in: a shell and the sleep it runs, each named with its process id and the project terminal it runs under, with Keep the worktree and Stop and delete at the bottom.](/screens/stop-programs-question.png)

  Answering on one screen, removing the worktree from the
  manager, or its project leaving dux (removed, deleted, or dropped by a configuration
  reload) closes the question on every other screen that is open; a question asked after
  that, such as the one the manager asks when it finds programs while removing the
  worktree, stays open. A browser whose connection was down meanwhile, however long, asks
  dux about its own question when it reconnects or comes back from the back/forward cache:
  a question settled meanwhile closes, and when dux can no longer tell (it restarted, or
  too many questions were settled since), the dialog closes and says so, and removing the
  worktree from the manager asks again. **Stop and delete** or **Keep the worktree**
  from a dialog whose question was already settled is refused: nothing is stopped, deleted
  or settled, a question asked since stays open, and the dialog closes with a status that
  says so. A screen that hears the settle before the question never opens it. A program that
  survives even the forced stop keeps the worktree, and dux names it so you can stop it
  yourself.
- **Something dux cannot see writes into it.** A server another program launched in that
  folder can still write while git deletes it. git then removes the worktree from the
  repository but cannot delete the folder. See below.

#### When something keeps writing into the worktree

dux does not delete such a folder on its own. It tells you what is left in it, and the
project's worktree manager lists the folder under **Left over after a delete** until it is
gone.

- **The branches stay.** The branches the delete was going to remove are kept, because the
  folder still holds their files. The message names them.
- **Delete folder…** asks first. The confirmation names the folder and offers to delete the
  kept branches too: ticked for a branch dux created, unticked (with a warning) for one that
  existed before the agent.
- **A branch that moved is kept.** If a kept branch now points at a different commit than
  when the folder was left behind, it is not deleted, and dux says so.
- **dux deletes only the folder that was left behind.** It refuses a folder outside its
  worktrees folder for the project, one reached through a symbolic link, one git lists as a
  worktree again, one that holds another worktree or repository, one that holds the
  project's own repository, and one an agent, a standalone agent or a terminal is using. If
  git cannot be asked, nothing is deleted.
- **If something is still writing,** the delete fails again, says what is left, and the
  row stays. Stop whatever is writing there first.
- **Delete the folder yourself** and the row stays for as long as a kept branch is still
  there, reading that the folder is already removed, so you can still delete the branch
  from it. Once none of its branches is left, the row goes away. A different folder or a
  link that took the folder's place counts as the folder being gone, and is never deleted.
- **Each kept branch says whether a delete can remove it.** One that moved since the folder
  was left behind, one another worktree has checked out, one with no recorded commit and one
  git cannot check are kept, and the row and the confirmation say which and why, with the
  `git branch -D` command to delete it yourself. When the folder is gone and no kept branch
  can be deleted, the row offers only **Copy path**.
- **The row stays while there is something left to do:** the folder, or a kept branch that
  still exists. Once neither is left, it goes away.

> [!IMPORTANT]
> dux only sees what it started. A program that fully detaches itself from the terminal
> session and the process tree, such as a `tmux new -d` session or a daemon that double-forks,
> is not seen at all: dux neither stops it nor counts it as using the worktree.
>
> Stop such a program yourself before you delete the worktree.

If you quit dux while a removal is still waiting, the quit finishes it before exiting. If dux
is killed or crashes first, the next start finishes it in the background and says so. It
never removes a folder that another agent has started using in the meantime.

> [!IMPORTANT]
> Worktrees are your data. Deleting an agent leaves its worktree on disk unless you tick
> its worktree box, which is why starting an agent from an existing worktree (see
> [the worktree manager](#the-worktree-manager)) can bring one back.
