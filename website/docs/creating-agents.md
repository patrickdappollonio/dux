---
title: Creating agents
description: The ways to spin up an agent in dux (fresh branch, GitHub PR, existing worktree, fork, or a plain folder you already have) and how provider selection works at creation time.
group: Guides
order: 10
---

An agent in dux is usually a CLI tool running in its own git worktree on its own branch.
Two agents on the same project work at the same time without touching each other's files,
and switching between them is instant.

First you need a project: the Add-project button in the browser, or the `add-project`
command in the terminal UI's palette. Either opens a project browser over the same
filesystem. Repository not on the machine yet? Skip the shell trip:
[Cloning a repository](#cloning-a-repository) clones it, adds it as a project and starts
its first agent in one go.

One path skips all of that. A **standalone agent** works right in a folder and edits the
files there, without a branch, a copy, a project or git. Give it a name and dux makes a
new folder for it, or point it at a folder you already have. See [Running a standalone agent](#running-a-standalone-agent).

Every path below exists on both front ends and does the same thing on each. Only the way
you reach it differs, so each section names both: a button or a row's `⋯` menu in the
browser, a palette command in the terminal UI.

## The mental model

Creating an agent does three things:

1. Creates, or attaches to, a git worktree for the chosen branch.
2. Runs your project's [`startup_command`](/docs/startup-commands), if one is configured.
3. Launches the provider CLI inside that worktree.

Worktrees live under a `worktrees/` subdirectory of dux's data directory:

- **Linux:** `~/.config/dux/worktrees/<project-name>/<folder>/`
- **macOS:** `~/.dux/worktrees/<project-name>/<folder>/`

The folder is the agent's name flattened into one plain folder name: every character other
than letters, digits (in any language), `-` and `_` becomes `-`. An agent named
`dependabot/cargo/tray-icon-0.26.1` gets the folder `dependabot-cargo-tray-icon-0-26-1`,
while its branch keeps the real name. A name with any character outside ASCII gets a short code
made from the full name on the end of its folder, so two names that look alike never share
one. A very long name gets a shortened folder name ending in the same kind of code, so it
fits on disk and two long names still get folders of their own. Two names that flatten to the same folder can't both
have one, so the second create is refused and the first agent's folder is left alone.
Agents created before dux flattened folder names keep the folders they already have.

Because each agent owns a real git worktree, your project's `.gitignore`, git hooks, and
local config behave exactly as they do in the main checkout.

## Naming an agent

Every creation path that makes a branch ends at a naming prompt, and there the name is
the branch name. Nearly any name git accepts for a branch works, so a pull request's head branch
can almost always name its agent, whatever it is called:

- **Refused as you type:** spaces become dashes, and the characters git never allows in a
  branch name (`~ ^ : ? * [ \` and control characters) don't go in at all, nor do
  bidirectional control characters, which git allows but which would make one name render
  as another.
- **Checked when you confirm:** no `..` or `@{`, it can't be `@` or `HEAD`, it can't
  start with `-`, start or end with `/`, contain `//` or end with `.`, and no part
  between slashes may start with `.` or end with `.lock`.
- **Anything else is fine:** dots, `@`, `+`, slashes and letters outside English all work.

Tick the pet-name checkbox in the naming prompt and dux generates a two-word pet name
such as `brave-morse`, for both the agent and the branch. Untick it and dux clears the
name it filled in, but keeps a name you typed. The checkbox starts unticked unless
`enable_randomized_pet_name_by_default` is on, and ticking it only affects the agent you
are naming. To make pet names the default for every new agent, turn the setting on:

```toml
[defaults]
enable_randomized_pet_name_by_default = true
```

A standalone agent has no branch, but its name follows these same rules, and an empty
name falls back to the folder's name
([details below](#naming-a-standalone-agent)).

This is the naming prompt in the terminal UI, with the pet-name checkbox ticked and the
generated name filled in:

![The terminal UI naming prompt for a new agent, with a generated pet name in the field, a ticked Use randomized pet name checkbox, and a ticked Copy uncommitted changes from the project checkout checkbox with the hint that the checkout must be on the same commit.](/screens/tui-name-new-agent.png)

### Renaming an agent

Rename an agent from its `⋯` menu in the browser, with `rename-agent` in the terminal UI,
or with `dux agents rename <agent> <name>` from a shell. The two UIs follow the same rules;
the command line refuses an empty name, because it cannot use one to go back to the default.

- **The name is what the agent shows.** The field holds the custom name you gave it, empty
  when there is none, with the name it falls back to shown faintly behind it. It follows
  the same rules as a branch name, a standalone agent's included.
- **Leave it empty to go back.** In the two UIs, an agent with a branch shows its branch
  name again; a standalone agent shows its folder's name.
- **Also rename the git branch** is a checkbox under the field, unticked by default, for
  agents that have a branch. Tick it and dux renames the branch to the new name as well.

  - The name can't be empty then, because a branch can't be renamed to nothing.
  - Once the branch carries the new name the agent shows its branch name, so a
    later branch rename carries the label along too.

> [!WARNING]
> Renaming the branch only renames it on this machine. When the branch has an open pull
> request, or a copy pushed to a remote, both stay on the old name, and the checkbox says
> so before you tick it. Push the renamed branch and update the pull request yourself.

A standalone agent has no branch, so its dialog has no checkbox.

## Creating a new agent from scratch

In the browser, open a project's `⋯` menu and pick **New agent…**. In the terminal UI,
run `new-agent` and pick a project from the chooser (every project is listed, including
ones with no agents yet). Either way dux checks that project's current branch, then opens
the naming prompt.

On both surfaces the project list is ordered by when each project was added, or when its
newest agent was, so a project you just added, or one that just received an agent, sits at
the top. In the terminal UI every project chooser shares that order, the ones for
[managing projects](#managing-a-project), browsing worktrees and opening a project
terminal included.

The terminal UI's chooser lists every project, how many agents each one has, the base
branch new agents start from, and where it lives, and its footer carries the way out to a
standalone agent:

![The terminal UI project chooser for a new agent, listing two projects with their agent counts and paths, and a footer key for creating a standalone agent instead.](/screens/tui-new-agent-chooser.png)

On confirmation dux creates a worktree on a new branch, branched from the project's
**leading branch**. Where that comes from:

- **When you add the project:** if the repository was on some other branch than its
  default, the add dialog asks whether to check the default out first. Say yes and the
  default branch leads; say no and the branch it was on leads instead.
- **Later:** checking out the project's default branch makes the default lead from then
  on.
- **If dux cannot save that change,** the checkout still happens but the old leading
  branch stays in charge, and dux tells you so in an error that stays up until you close
  it. Run the checkout again once the problem is fixed.

If the name matches an existing local branch, dux asks whether to attach to that branch
instead, which is what you want when continuing work that already started.

> [!IMPORTANT]
> Attaching matters at the other end of the agent's life. dux remembers that the branch
> existed first, so the delete dialog's "also delete the branch" box starts **unticked**
> for it, with a line saying the branch predates the agent and how many of its commits
> are pushed nowhere. Tick it and the branch goes anyway; leave it and the worktree goes
> alone. A second box covers the other branches the agent's worktree has been on. The [delete section of Web agents](/docs/web-agents#kill-versus-delete) has the full rules.

### Changing the base branch

Cloned on the wrong branch, or want new agents to start from `develop`? Change the
project's base branch, the one new agents branch from. In the browser it is **Change base
branch…** in the project's `⋯` menu; in the terminal UI it is the
`change-project-base-branch` palette command, or the same row in a project's action list
(see [Managing a project](#managing-a-project)).

#### How the list works

dux fetches `origin` first, then lists every local branch and every branch that only
exists on `origin`.

- **The fetch** is tried once more if it fails and there is time left, unless origin did
  not let dux in, and dux gives up after 15 seconds in all. When it does, the list shows
  origin's branches as last fetched and says why.
- **The fetch runs no password program.** dux runs it by itself, so a password program
  you configured is not opened, and it signs in only through an ssh agent or a credential
  helper that stores your credential. When origin does not let it in, the list says why in
  git's or ssh's own words and what would let git sign in without asking; see
  [which git work may open your password program](/docs/configuration#which-git-work-may-open-your-password-program).
- **The current base** is marked, and the list is searchable.
- **A branch another worktree has checked out,** usually an agent's own branch, is listed
  but cannot be picked, and the row names who holds it: git will not check out one branch
  in two places.

#### Freeing a branch an agent holds

1. Delete that agent with its worktree, and untick the box that also deletes the branch.
2. For a worktree no agent holds any more, remove it from the project's worktree manager,
   again with that box unticked.
3. For a worktree whose folder is gone, remove it from the project's worktree manager too.
   That only unregisters it from git and leaves the branch alone. Deleting its agent does
   not unregister it: dux leaves a worktree whose folder is not there as git has it. (Git
   still counts such a worktree as holding its branch until it is unregistered.)

The error dux shows names the way out that applies.

> [!CAUTION]
> The agent delete dialog ticks "also delete the branch" by default for a branch dux
> created, and the worktree manager ticks it by default for the branch of every worktree dux
> made. Leave it ticked
> and the branch you wanted as the base is deleted along with the worktree.

#### What happens when you pick one

Pick a branch and dux asks first, because the project folder switches to that branch.
Confirm and dux checks it out in the project folder (creating the local branch from
`origin`'s first when only `origin` has it), then makes it the base. If git refuses the
switch, for example because uncommitted changes in the folder would be overwritten, dux
says so in an error that stays up, and the base stays where it was.

> [!NOTE]
> Uncommitted changes that do not conflict with the new branch travel with the switch and
> stay in the project folder, the same as with a checkout in your own terminal.

### Switching and pulling safely

These rules apply to every time dux switches the project folder to a branch or pulls into
it: changing the base branch, checking out the default branch, creating an agent, an
agent's **Pull** and **Pull project**.

**A branch that only exists on a remote.** dux creates the local branch from `origin`
when `origin` has it, otherwise from the one remote that has it. Your
`checkout.defaultRemote` setting is not consulted. When several remotes have the branch
and none of them is `origin`, dux refuses the switch and asks you to create the local
branch from the remote you want first.

> [!CAUTION]
> When the branch you switch to (or pull in) tracks a path where an ignored folder or file
> stands, git deletes or overwrites it to make room: it treats ignored files as
> disposable.
>
> dux refuses the switch or pull, and changes nothing, when that folder holds, or that
> file sits inside, something it knows about:
>
> - an agent's worktree,
> - a standalone agent's folder,
> - a project's repository, or
> - a terminal working there.
>
> Any other ignored folder or file git still replaces, as it would in your own terminal,
> so move it aside first if it matters.
>
> The same goes when the incoming commit deletes every file in a folder (git removes the
> folder too) or deletes or replaces a link, even one the branch tracks: dux refuses when
> one of those lives or works there.

> [!NOTE]
> dux's own pulls and branch switches never update submodules, even when your git config
> sets `submodule.recurse`: the submodule pointer moves, the submodule's files stay where
> they are. Run `git submodule update` yourself when you want them to follow.

### Pulling before create

By default dux pulls the leading branch first, so the new agent starts from the freshest
upstream commit:

```toml
[defaults]
pull_before_creating_agent_by_default = true
```

The pull is best-effort. It is fast-forward only, never a merge or rebase, it is skipped
for repos with no `origin` remote or when `origin` has no branch of that name, and a failed pull does not block creation: the agent
starts from the local branch state and the status message says so. That includes a pull
dux refused because it would have deleted a folder it knows about (see [Switching and pulling safely](#switching-and-pulling-safely)).

When your local leading branch and `origin`'s copy of it have each moved on, so neither
can fast-forward to the other, dux does not touch the project's checkout or its branch.
The new agent starts from the latest commit it just fetched from `origin`, and the status
message says how many commits each side has that the other lacks. Bring the checkout in
line yourself, from a terminal on the project, whenever you like. When `origin` cannot be
reached, the agent starts from the local branch and the status message says the fetch
failed; the details are in `dux.log`.

The one exception is a create that [copies uncommitted changes](#copying-uncommitted-changes)
when the checkout has some. Those changes only fit the commit the checkout is on, so the
agent starts from your local leading branch instead, behind `origin`, with the changes
copied in. The status message says so, with both counts; merge or rebase the agent's branch
from a terminal on the agent when you want `origin`'s commits. The naming prompt warns you
before you create: with the copy box ticked, a warning under it (a pill in the browser)
says the agent will start from the local branch and how far the two sides have moved
apart. Untick the box and the warning goes, and the agent starts from `origin`'s latest
with the changes left in the checkout.

![The browser's New agent dialog for a project whose main and origin have each moved on, with the copy box ticked and a warning pill saying the agent will start from the local main, behind origin, with how many commits each side has.](/screens/new-agent-drift-warning.png)

In the browser the warning also goes once dux has asked whether to attach to an existing branch of the name you typed, because an attach starts at that branch. The warning compares the branch with `origin`'s copy
as dux last fetched it, without contacting `origin`, so it can miss commits pushed since;
the fetch when you press create decides, and the status message says where the agent
started.

### Copying uncommitted changes

Creating an agent can copy the project checkout's uncommitted and untracked changes into
the new worktree, so in-progress work travels with the agent. Both surfaces have a
per-agent checkbox in the naming prompt, which says how many files the checkout has
uncommitted, such as **(3 files)**, once dux has counted them; it says no number for a clean
checkout. It starts unticked; to have it start ticked, set the default in config:

```toml
[defaults]
copy_uncommitted_changes_by_default = true
```

On the command line, `dux agents add` copies only when you pass `--copy-uncommitted`,
whatever the setting says.

Changes are copied only when the project checkout and the new worktree are on the same
commit. When they are not, creation still proceeds and the status message notes that
nothing was copied.

Never copied: files matched by `.gitignore`, submodule and embedded-repository contents,
and empty directories.

## Cloning a repository

When the repository you want to work on lives on a remote and not on this machine, one
action clones it, adds it as a project and starts its first agent there. In the browser it is
**Clone a repository…**, beside **Add project…** under **Projects** in the menu the
launcher's **▾** opens, and in the app menu's **Add project** submenu. In the terminal UI it is the
`clone-project` palette command.

Both open the same short form:

- **The address.** Anything `git clone` takes, plus the spellings you would copy from a
  browser or type from memory:
  - **`owner/repo`** is a repository on GitHub, like `example/application`. A pull
    request number after it (`example/application#123`) is ignored.
  - **`host/owner/repo`** works on any host whose name has a dot in it and no port, like
    `github.com/example/application` or `gitlab.example.com/team/app`.
  - **A page pasted from GitHub**, like `https://github.com/example/application/issues`,
    `…/tree/main`, `…/pull/7`, `…/security/dependabot` or `…?tab=readme-ov-file`, clones
    the repository the page belongs to: everything after `owner/repo` comes off. A full
    address keeps the `https://` or `http://` and the port you pasted
    (`https://github.com/example/application.git` here); without the `https://`
    (`github.com/example/application/tree/main`) it is read like `host/owner/repo`. That
    goes for `github.com` always, and while the GitHub integration is on, for every host
    your `gh` is signed in to (and, with older `gh` versions, hosts whose name starts with
    `github.`). To work on a pull request itself, use
    [New agent from PR](#creating-an-agent-from-a-github-pr).
  - **Nothing is cut anywhere else.** `owner/repo/tree/main` with no host, and
    `host/owner/repo` with more after it on a host that is not GitHub's, go to `git clone`
    exactly as typed, which reads them as folders on disk. On those hosts a longer path can
    be the repository itself, so for one in a GitLab subgroup paste its full address,
    `https://gitlab.com/group/subgroup/repo.git` or `git@gitlab.com:group/subgroup/repo.git`.
  - **Everything else goes to `git clone` exactly as typed:** a full address with nothing
    after `owner/repo`, `ssh://…`, `git@host:owner/repo.git`, a `file://` address, a path
    on disk (one that starts with `/`, `./`, `../` or `~`), and a page address carrying a
    user name, a token or a `%` escape.

  `owner/repo` and `host/owner/repo`, and a GitHub page written without `https://`, become
  `git@host:owner/repo.git` when the GitHub integration is on and sees that your `gh`
  uses SSH for that host, and `https://host/owner/repo.git` otherwise, which is also what
  you get while the GitHub integration is off. To clone a local folder whose path looks
  like one of these (say `owner/repo` under your current folder), start it with `./`.
- **The destination folder.** It fills itself in as your project browser's start
  directory plus the repository's name, and keeps following the address until you edit
  it. A leading `~` works; otherwise give a full path.
- **The first agent's name**, with the same pet-name checkbox as every other naming
  prompt. Leave the name empty and dux picks a pet name for you.

Then dux runs a full clone, checks out the remote's default branch, adds the folder as a
project with that branch as its base branch, and starts the agent on a fresh branch under
the provider every new project gets by default. One progress message covers the lot and
ends with one outcome: the agent is running, or what stopped it and how far it got.

- **In the browser** the dialog closes as soon as the clone starts, and dux selects the
  new agent when it appears, however long that takes.
- **In the terminal UI** the status line carries the progress and the outcome.
- **A problem dux spots straight away** keeps the form open with the reason. In the
  terminal UI, a refusal or a failed clone that arrives after the form has closed hands
  your typed values back the next time you open it, so a typo in the address costs you one
  fix rather than the whole form.

> [!IMPORTANT]
> **dux never asks for anything on a terminal while it clones.** It uses your own git
> setup. With no password program configured, a clone that would have to ask fails
> straight away with git's or ssh's own message instead.
>
> - **Works as in your shell:** your ssh agent and keys, URL rewrites, credential helpers
>   that answer without asking (a stored token, a keychain), and a password program you
>   configured (`GIT_ASKPASS`, `SSH_ASKPASS` or `core.askPass`), which may open its window
>   because you started the clone.
> - **Do first, once:** connect to a host you have never used from a shell (or clone
>   anything from it) so it is trusted, and load an ssh key with a passphrase into your
>   agent.

More about how dux clones:

- **The machine that clones is the one dux runs on.** A path or `file://` address is read
  from that machine's disk, not from the device your browser is on, and the destination
  is on that machine too.
- **The destination must be new or an empty folder**, its parent folder must already
  exist, and it cannot already be a project. dux will not clone into a symbolic link, and
  will not start a second clone into a folder it is already cloning into.
- **A user name and token in the address work, and dux keeps them out of sight.** Every
  message and log line dux writes shows the address without them. git itself still saves
  the address as you typed it in the clone's own `.git/config`, which is your call.
- **Submodules are not initialized**, the same as everywhere else in dux.
- **The `dux` command line has no clone command.** Clone from the browser or the terminal
  UI.

### How long a clone runs

There is no time limit, only a silence limit. A big repository is slow, not stuck.

- **Quiet for too long:** a clone that goes quiet for
  [`[git] clone_stall_seconds`](/docs/configuration#how-long-a-clone-may-go-quiet-git)
  (5 minutes by default) is stopped, and the message says so.
- **Still going after 30 minutes:** its spinner turns into a warning while git carries on,
  and the outcome still arrives when it ends.
- **No cancel button:** quitting dux stops a running clone.

### When a clone stops partway

dux never deletes anything you put there. The one folder it ever removes is a destination
it created itself for this clone, and only while that folder is still empty. Everything
else stays, so what is left depends on where it stopped. The message always says which of
these happened and what to do next.

| What stopped it | What you have afterwards |
|---|---|
| A check before git ran (bad name, folder not empty, and so on) | Nothing changed. |
| git failed (wrong address, no access, the host refused) | Nothing added. git clears out what it wrote. |
| The clone went quiet for too long, or dux quit mid-clone | Nothing added. The destination may hold part of a clone, and dux leaves it there (see below). |
| The remote has no commits yet | The clone stays, no project is added. |
| The remote's default branch could not be checked out | The clone stays, no project is added. |
| Adding the project failed | The clone stays, no agent is created, and the message gives the reason. |
| A branch named like the agent already exists in the clone | The project is added, no agent is created. Use New agent with another name. |
| The agent could not start | The project is added, and the message says why the agent is missing. |

What to do next, for the cases that need more than the table says:

- **git failed:** if dux created the destination folder, it goes too. An empty folder you
  made yourself stays.
- **Quiet too long, or dux quit:** remove the leftover destination before trying again.
  dux refuses a folder that is not empty, and says an earlier clone may have been
  interrupted there.
- **No commits yet:** use Add project on the folder, which offers to make a first commit.
- **Default branch not checked out:** check a branch out in the folder, then use Add
  project.
- **A branch named like the agent exists** (the default branch included): pick another name
  with New agent, which also offers to attach to that branch.

## Creating an agent from a GitHub PR

> [!NOTE]
> Pull request features work through the `gh` CLI, so they cover github.com and any GitHub
> Enterprise host `gh` is signed in to. A GitLab merge request, a Bitbucket pull request or
> any other forge's address is refused with a sentence naming the host. Plain git does not
> care: cloning a project and everything an agent does in its worktree works with any host
> git can reach.

In the browser, **New agent from PR…** in the menu the **▾** beside **New agent…** at the
bottom of the sidebar opens, under **Agents**, or in a project's own `⋯` menu to start from that
project. In
the terminal UI, the `new-agent-from-pr` palette command.

This path needs the `gh` CLI installed, authenticated with `gh auth login`, and
`github_integration` on, which it is by default:

```toml
[ui]
github_integration = true
```

dux checks `gh` at startup and again whenever you switch the integration on, so running
`gh auth login` while dux is up is enough. If `gh` is missing or none of its logins work,
the path is hidden outright on both front ends. One expired login does not take the
others down: if you are signed in to two hosts and one token is stale, the working host
keeps the GitHub features on.

**A failed check is never final.** While GitHub features are unavailable, dux asks `gh`
again in the background every few minutes and turns them back on as soon as it works, so a
GitHub rate limit or a short outage while dux was starting does not mean restarting it.
The interval is yours:

```toml
[ui]
github_probe_interval_secs = 300  # 0 turns the periodic re-check off
```

`0` disables the periodic re-check entirely; asking on demand still works. Any other
value is clamped to between 30 seconds and 21600 seconds (6 hours), and dux logs a
warning once when it clamps one, so a mistyped `1` cannot have it launching `gh` every
second.

You can also ask right away: **Re-check GitHub** in the browser's settings menu under
**Configuration** (shown while GitHub integration is on), or the `recheck-github` palette
command in the terminal UI. Either way dux tells you what it found, including why it
still cannot use `gh`.

**GitHub Enterprise works, on any hostname `gh` is logged in to.** A company server at
`git.company.example` is treated exactly like `github.com` once
`gh auth login --hostname git.company.example` succeeds, for the PR banner and for this
path.

An older `gh` that cannot report its hosts gets two stricter fallbacks:

- **A single yes-or-no login check:** any host in trouble switches the GitHub features
  off.
- **Host recognition:** `github.com` and `github.*` only. If your enterprise host is
  spelled anything else, upgrade `gh`.

### The reference comes first, and dux works out the project

Open this from the global command and the first thing you see is the reference field. No
project is asked for: paste the link and dux compares the repository it names against
every project you have.

- **One project is a checkout of that repository.** dux goes straight on to resolve the
  pull request and name the agent.
- **Two or more are.** dux shows you just those and asks which one this agent belongs in.
- **None is.** When the reference names a repository and a pull request number on a host
  `gh` is signed in to, dux looks the pull request up and offers to set it up:

  - The terminal UI and the browser show the pull request's title and branch and ask
    before they clone the repository, or, when the folder it would clone into already
    holds a checkout of it, before adding that folder as a project.
  - The agent then starts on the pull request's code. The folder and the agent's name are
    editable, and **Choose an existing project** keeps the project picker one stop away.
  - When dux can tell beforehand that the agent would need a
    [review copy](#naming-and-fetching), the offer says so and asks first: the same
    warning and unticked **Create a review copy** box as below, and dux won't clone or add
    until you tick it. A name you type that is spelled like a review copy of the pull
    request's branch gets the same question.
  - A reference with no number, or a pull request dux could not look up, gets the project
    picker instead, with the lookup's own sentence when that is what failed.

> [!IMPORTANT]
> The clone is the same one [Cloning a repository](#cloning-a-repository) does. It uses
> `gh`'s git protocol setting for that host and never prompts on a terminal. Over SSH,
> connect once in a terminal first with `ssh -T git@<host>`, so the host is known; over
> HTTPS, a private repository needs git credentials set up outside dux, for example with
> `gh auth setup-git`.

Some projects cannot be compared at all: the directory is gone, git cannot read an
`origin`, or the address is on a host `gh` is not signed in to. dux reports those as
unknowns rather than claiming no project has the repository, so if the message mentions
projects it could not check, one of them may be the checkout you wanted.

To start from a project instead, use the "choose an existing project" action under the
field. Anything you have typed comes with you. Opening this path from a project's own `⋯`
menu in the browser starts in that mode.

### What the field accepts

It accepts many spellings, so you can paste from a browser bar or a chat message, or type
from memory. Every one of these names the same repository:

```
example/application
github.com/example/application
git@github.com:example/application.git
https://github.com/example/application
https://github.com/example/application/issues
https://github.com/example/application/security/dependabot
```

A trailing path is a browser route and is ignored, so a link copied off the Files or
Commits tab of a pull request works as-is. On top of those, the pull-request spellings:

```
https://github.com/example/application/pull/123
example/application#123
#123
123
```

`example/application#123` names **no host**, and dux does not assume github.com for it:
it looks for that repository across all your projects on whatever host each one is on, so
it finds your company server's checkout if that is the only one you have.

A number on its own, `#123` or `123`, is the one form that needs a project already chosen,
because by itself it does not say which repository it is in. With no project, dux refuses
it and points you at "choose an existing project".

An address with a scheme is read by the same rules a browser uses, so
`https://github.com/acme/widget/../gadget` names `acme/gadget`, and percent escapes are
decoded. A scheme dux does not speak is refused. This leniency applies only to what
**you** type: a project's own `origin` is read by git's rules, where a trailing path is
part of the address.

Each project's `origin` is read fresh every time, so editing a remote, changing a git
`insteadOf` rewrite, or repairing a broken address takes effect immediately.

### Naming and fetching

Once the pull request resolves, dux asks you to confirm or edit the branch name,
pre-filled with the PR's head branch. In the terminal UI that is a second prompt; in the
browser the reference and the name are two fields in one dialog.

The name you confirm is
what the fetch targets: dux fetches the PR's head ref into that local branch, then
creates a worktree on it. If dux cannot fetch the pull request, nothing is created and
the message says why.

#### If a local branch of that name already exists

From a previous fetch, say. dux first fetches the pull request's head and checks that your
branch contains it.

- **It contains the pull request:** dux attaches to it, and the delete dialog later offers
  that branch unticked, the way it does for any branch you had first.
- **It is only behind,** with no commits of its own and not checked out anywhere: dux
  moves it forward to the pull request's latest commit and attaches to it, and the
  confirmation says it did.
- **It has gone its own way:** dux leaves your branch alone and offers a
  [review copy](#review-copies) instead.

With no local branch of that name, dux fetches the pull request head into a new local
branch, even when your project already has a branch of that name on the remote, because a
pull request from a fork often shares its branch name with an unrelated branch there.
That local branch is dux's own, and the delete box is ticked by default.

Nothing dux does
to it reaches the remote: the branch on GitHub, and the pull request itself, are
untouched either way.

#### If another agent already has the code

dux creates nothing, whatever name you typed. An agent has it when its branch is the pull
request's own branch (or a review copy of it) and contains the pull request's latest
commit, or when its branch sits exactly on that commit. An agent working on a pull request
stacked on top of this one does not count.

dux tells you which agent has it and where, and suggests opening a new tab in that agent,
which works in the same folder on the same code. An agent on that branch that does not
have the pull request's code yet gets the fresh copy below.

#### Review copies

If the pull request's branch is already checked out somewhere (by your project folder, or
by a worktree in the middle of a rebase or a bisect), git will not check it out a second
time. A branch that has gone its own way from the pull request is not the pull request's
code either. In both cases dux can make a **review copy** instead:

- **What it is:** the pull request fetched into a new branch named after it, in a clean
  worktree. That is handy when you want a second agent to review the work with none of the
  first one's leftovers.
- **Its name:** `feat-x-review` for a branch called `feat-x`, then `feat-x-review-2` and so
  on, up to `-review-20`.
- **Its content:** the pull request as GitHub shows it. The message that confirms it says
  where the original branch is checked out.
- **Its link:** the new agent is linked to the pull request, so its status pill follows
  it. If the link cannot be made, the confirmation says so as a warning, and you can attach
  the pull request to the agent yourself.
- **Its pushes:** a push from it goes to its own branch, never to the pull request's.

dux never makes the copy on its own. It stops first, creates nothing, and tells you why
the branch cannot be used and what name the copy would get. Because a push from the new
agent lands on that copy's branch and not on the pull request, you have to agree to that:

- **In the browser,** the New agent dialog reopens with your reference and name still
  filled in, a warning, and an unticked **Create a review copy** box. **Create** stays
  disabled until you tick it.
- **In the terminal UI,** the name prompt reopens the same way.
- **On the command line,** the same refusal is printed, and running the command again with
  `--review-copy` agrees to it.

If the branch changes between the warning and your answer so that the copy would be needed
for a different reason or under a different name, dux asks again instead of going ahead.

> [!IMPORTANT]
> A review copy is a branch of its own. Pushing from the agent never updates the pull
> request, so if you meant to add commits to the pull request, free its branch and create
> the agent again instead.

> [!WARNING]
> Commits you have not pushed yet are not in the copy.
>
> - **The copy is only behind the busy branch:** the confirmation leads with how many
>   commits it lacks, as a warning. Push first if the reviewer should see them.
> - **The two have gone separate ways** (a pull request that was rebased or force-pushed,
>   or one from a fork whose branch happens to share a name with yours, such as `main`):
>   there is no count and no warning, because the copy is not an older version of the busy
>   branch: it is not missing commits, it is a different history.

#### Names you type yourself

- **Spelled like a review copy** of the pull request's branch, such as `feat-x-review`:
  that makes a review copy all the same, so dux asks about it the same way.
- **Any other new name** needs no question.
- **Checked out elsewhere, and not the pull request's branch:** refused, with the place it
  is checked out, so you can pick another.
- **Already a local branch without the pull request's code:** refused too.

### How PR status stays fresh

With `github_integration` on, dux shows a PR status pill on each agent. These refresh it
right away:

- bringing the agent to the foreground (an inactive agent whose pull requests are all finished is skipped),
- creating the agent,
- renaming its branch,
- the agent exiting, and
- asking for it: **Refresh pull request information** in the banner's `⋯` in the browser,
  or the `refresh-pull-requests` palette command in the terminal UI, asks GitHub about the
  selected agent's pull requests on the spot.

A background poll notices the rest, a push included, along with changes made on GitHub
itself:

```toml
[ui]
# Seconds between PR-status polls. This is what notices a push or a change made
# on GitHub. Set to 0 to rely on the events above alone.
pr_poll_interval_seconds = 180

# Seconds between those polls for agents under "Inactive" in the agent list:
# the detached ones, and the ones whose process exited. Nobody is working in
# one, so its pull request is polled on this much slower clock. The default is
# 12 hours. Set to 0 to stop polling inactive agents entirely.
pr_poll_inactive_interval_seconds = 43200
```

How the two settings behave:

- **Ranges:** any non-zero `pr_poll_interval_seconds` is held to 30 to 21600 seconds, and
  any non-zero `pr_poll_inactive_interval_seconds` to 30 to 604800 seconds (7 days).
- **Inactive rounding:** the inactive period rounds up to the next active poll, and a value
  below `pr_poll_interval_seconds` behaves as that interval.
- **Turning the active poll off** (`0`) turns the inactive poll off as well.
- **Coming back from Inactive,** because you reconnected to it or started it again, checks
  the agent right away rather than waiting out the slow clock. The other event-driven refreshes
  above ignore which section an agent is in.

Every branch the agent's worktree has been on is tracked, not only the current one, and a
pull request dux finds on any of them stays with the agent. The earlier branches take turns
on the poll; [How much dux asks GitHub about earlier branches](/docs/configuration#how-much-dux-asks-github-about-earlier-branches-ui)
has the two settings for that. A pull request that is already merged is not asked about
again, and every other one is refreshed wherever it lives, an attached one from another
repository included.

When a branch name is reused, dux keeps the pull requests opened after the branch was born
and leaves older ones alone. When it cannot tell when the branch was born, it takes the most
recent pull request on it, preferring one that is open.

A pull request that was merged, and its branch deleted, before dux ever saw it is still
found by the branch's name. Because branch names get reused, dux takes such a match only
when:

- the pull request came from the agent's own repository rather than a fork,
- its last commit is the branch's: in the agent's local branch, or the last commit dux saw
  on the branch, or behind it, and
- it was opened after the branch was born, when dux knows when that was.

Anything else is left alone, and you can attach the pull request by hand.

If your GitHub API quota runs low, or GitHub starts erroring, dux pauses PR checks until
it recovers and tells you: a status line in the terminal UI, a toast in the browser. A
refresh you ask for yourself still asks during a pause; if GitHub refuses, it says so.

#### The PR banner

> [!NOTE]
> Status tracking and the banner go through `gh`, so they follow pull requests on GitHub and
> GitHub Enterprise only. On a GitLab or Bitbucket project the agent works as usual and
> has no pill.

Above or below the agent's terminal, a one-line banner carries a pull request's number,
its state and its title, on both surfaces. An agent with several pull requests shows one at
a time, the first in its order, with a count of how many it has.

- **Click it:** clicking the banner opens the pull request it shows in your browser. In the
  browser the counter, the arrows and the list at its right end are separate controls; see
  [The PR banner](/docs/web-git#the-pr-banner).
- **Step through them:** the arrows in the browser, and in the terminal UI the
  next-pull-request key while the agent pane is not taking your typing (while it is, that
  key reaches the agent). The help overlay names it.
- **From the keyboard:** in the terminal UI the `open-current-pr` command opens the one the
  banner shows. It is the way in while an agent pane is maximized, since the maximized
  surface covers the banner (the banner also steps aside while you are typing into the
  pane).
- **All of them:** the `pull-requests` palette command in the terminal UI, and **Pull
  requests…** in the agent's ⋯ menu in the browser, list every one with ways to attach, hide,
  detach and reorder them.
- **Refresh them:** **Refresh pull request information** in that same browser menu, and the
  `refresh-pull-requests` palette command in the terminal UI, ask GitHub about the agent's
  pull requests right now; see [Refreshing pull
  requests](/docs/web-git#refreshing-pull-requests).
- **Which side:** `pr_banner_position` under `[ui]` is `"top"` or `"bottom"`, and the
  default is `"top"`. Anything else falls back to the default.

```toml
[ui]
pr_banner_position = "top"
```

The terminal UI's `toggle-pr-banner-position` palette command and the web's Preferences
flip it too.

## Creating an agent from an existing worktree

Every surface can start an agent in a worktree the project already has: one dux made that
no agent holds any more, or one you made yourself with `git worktree add`.

- **In the browser:** **Worktrees…** in a project's `⋯` menu, or **New agent from existing
  worktree…** in the launcher's menu, which asks for the project first and offers **Back**
  to return to that list.
- **In the terminal UI:** the `new-agent-from-worktree` palette command, or, for a worktree
  of your own, the `manage-worktrees` palette command.
- **From the command line:** `dux agents add --project <project> --from-worktree <path>`;
  see [creating an agent](/docs/command-line#creating-an-agent).

Each surface keeps your own worktrees apart from dux's:

- **The browser's worktree manager** lists the worktrees dux made that no agent holds
  first, then **Your own worktrees**, then the ones dux cannot tell who made, and below
  them the ones an agent holds, something is using, or dux is removing. Its pictures are in
  [the worktree manager](/docs/web-agents#the-worktree-manager).
- **The terminal UI's picker** labels each row `managed` for a worktree dux made,
  `external` for one of yours, `unknown` for one dux cannot tell who made, and `project`
  for the project's own checkout. The rows you can pick come first, then the ones dux
  cannot tell who made, under a heading of their own and each saying why. A row an agent
  works in names that agent. The terminal UI's worktree manager lists yours in a group of
  their own, as the browser's does.
- **The command line** takes the worktree's path and works out who made it on its own.
  `dux projects worktrees ls` lists every one of them, tells them apart in its `MADE BY`
  column, says whether an agent can be started in each, and in its `NOTE` column why the
  project does not remove one dux made, or that a worktree's folder is gone.

![The terminal UI's New Agent From Worktree picker for demo-api: docs-pass labelled managed and retry-budget labelled external under Available Worktrees, then, greyed out, cache-warmup under Already Has Agent with the name of the agent that works in it, old-spike under Unavailable with the reason that its folder is gone, and the project's own checkout under Project Checkout.](/screens/tui-new-agent-from-worktree.png)

The project's own checkout is never selectable; dux keeps that for you. You can't pick a
worktree an agent already works in either, nor one dux can't start a new agent in, such
as one whose folder is gone, one with no branch checked out, another project's checkout,
or one dux can't tell who made. Both surfaces still list them, greyed out. The browser gives the
reason on the row or in its tooltip. The terminal UI puts them below the ones you can pick:
the worktrees dux can't tell who made under a heading of their own, each with its reason on
the row; the worktrees agents hold under another, each naming its agent; and the rest under
a third, each with its reason on the row. The terminal UI lists the project's checkout last,
under its own heading; the browser leaves it out.

### A worktree dux made

dux keeps a record of every worktree it makes, and a worktree is dux's only when that record
says so. The record stays when you delete the agent and keep its worktree, so the worktree
is still dux's afterwards, even once you rename its project. After a rename it no longer
sits in the project's folder, so dux starts no agent of the project in it, and it is never
taken for one you made. The project's worktree manager still lists it as dux's and removes
it. The record lives in dux's session database, and a factory reset deletes it; see
[what dux remembers](/docs/introduction#what-dux-remembers-and-for-how-long).

A record ends for good when its worktree does. If you delete dux's worktree by hand, or put
a worktree of your own in its place, dux takes whatever is at that path afterwards, inside
its `worktrees/` directory, for one it cannot tell who made, never for its own, however
often it looks. The one way back is the folder dux made itself: move it back to its path,
with git still listing it as a worktree of the project, and dux takes it for its own again
the next time it looks. Recreating an agent's working copy brings the same worktree back as
dux's, also after dux has found its folder gone, as long as nothing is at its path. Once dux
has found a folder at that path that it cannot confirm is the one it made, it no longer
offers to recreate the working copy, and the agent's info says why. A recreate also stops
while git still registers a worktree at that path that you locked, or that is on a branch
dux cannot show it created for the agent: unlock it, or clear git's registration of that one
worktree with `git worktree remove` and its path, then recreate. That command leaves the
registrations of your other worktrees as they are, a worktree on a disk that is not mounted
included.

While an agent runs, dux notices a worktree of yours put where the agent's was, at its
branch check (`branch_sync_interval` in `[ui]`; with it set to 0, only when dux starts or
lists the project's worktrees, as its worktree manager does): the agent keeps the branch dux
gave it, and its delete dialog offers none of your branches. From then on dux leaves that
folder alone for the agent, as it does a folder that is gone: the Changes
pane says why instead of listing what is there, and staging, unstaging, committing and
discarding, push, pull, the startup command's rerun, a terminal, starting, restarting or
adding a tab, a fork, renaming the agent together with its branch and, in the browser,
opening, saving, creating, renaming or deleting a file in the editor and dropping a file
for the agent are refused and say why. The agent's CLI and its terminals that were already
running in that folder keep running: dux stops none of them, and tells you once, in a
message that stays until you dismiss it, that it starts nothing new there. dux remembers
this across a restart, and moving the folder dux made back to its path ends it.

dux leaves an agent's folder alone in the same way, that agent's and no other, while it
cannot read its own record of that agent's worktree. It reads the record again at the next
branch check and at the next start (with branch checks turned off, at the next start or the
next change to the agents list), and once it can, the agent works as before; `dux.log` says
why the read failed.

Deleting an agent or a project with its worktrees, and a factory reset, remove a worktree
only while it is still the one dux made. A delete leaves the folder you put in its place,
with its files, git's registration of it and your branch, and still deletes the agent's
branch when you ticked its box, but only one it shows it created for the agent that no
worktree git lists has checked out; it says what became of the folder, the registration
and the branch. A factory reset leaves the agent's branch there too.

When the worktree's folder is not there, say because the disk it is on is not mounted,
deleting the agent or its project, and a factory reset, leave git's registration of that
worktree as it is, whoever made it, and say so. dux still deletes the agent's branch when
you ticked its box, but only one it shows it created for the agent that no worktree git
lists has checked out. Unregister the worktree from the worktree manager once you are sure
the folder is not coming back, or, once its project is deleted too, with
`git worktree remove`. An agent whose worktree was already deleted and pruned is deleted as
a plain success, saying its worktree was already gone.

dux knows the folder it made, not just its path. If you restore dux's `worktrees/` directory
from a backup, or copy it somewhere else, dux can no longer tell which worktrees in it it
made, and lists them as ones it cannot tell who made. On a disk that keeps no creation time
for folders and reuses their numbers, a different folder can pass for the one dux made.

Pick one with no agent and dux starts a new session in it, on its branch, with its files as
they are. The branch came with the worktree, so the agent's delete dialog later offers that
branch unticked, with a line saying it came with the worktree.

### A worktree of your own

A worktree is yours when you made it outside dux's `worktrees/` directory, or inside an
agent's worktree under a folder whose name starts with a dot, such as
`.worktrees/feature-x`. A worktree inside an agent's worktree under a plain name, such as
`feature-x`, could be one an older dux made, so dux cannot tell who made it (see below).

dux starts the agent right in your worktree, on the branch it has checked out: no new
worktree, no new branch, nothing copied. The agent edits your files where they are, and it
starts a new conversation, never one you had in that folder outside dux. Before you create
it, the browser shows a caution under the name box and the terminal UI's naming prompt says
the agent will work in your worktree as it is. Once the agent starts, the terminal UI and
the browser say so again in a note, which adds that the project's startup command did not
run when the project has one.

> [!WARNING]
> The agent works in your files as they are. Anything else working in that worktree at the
> same time, such as an editor, another tool or an agent you run outside dux, can clash
> with it.

**What it has.** The agent belongs to its project and follows whatever branch you check out
in the worktree. Like any agent of the project, on every surface, it has the project's
environment variables, the Changes pane, pull request detection, push, pull, fork and the
startup command's rerun. Push and pull treat your git setup with care:

- Push sends the branch only to `origin`, under the same name, and changes nothing in
  git's configuration: it never sets the branch's upstream.
- Push and pull refuse when the branch is set up to go somewhere else, such as another
  remote or another branch name, and pull refuses a branch with no upstream. Push or pull
  with git in a terminal instead.

**What it does not get.**

- **The startup command at the start.** The project's
  [startup command](/docs/startup-commands) does not run when the agent starts in your
  worktree, because dux leaves the worktree as it is. If the worktree needs it, run it from
  the agent: **Rerun startup command** in the agent's `⋯` menu in the browser, the
  `rerun-startup-command-on-agent` palette command in the terminal UI, or
  `dux agents startup rerun <agent>`. Or open a terminal in the worktree and run the
  command yourself.
- **A branch rename.** Renaming the agent never renames your branch.
- **A recreate.** If the worktree goes, dux never recreates it: bring it back with git, or
  delete the agent.

All of this works only while the folder is still that worktree of the project's
repository. If you remove the worktree, or something else takes its place, dux stops
running git there and its Changes pane says what it found; pull requests already attached
keep refreshing. A tab or a terminal that starts while git cannot confirm the folder is
still the project's worktree gets only the global environment variables, and dux says why.

**dux never removes it.** dux never creates, moves or removes your worktree, and never
deletes its branch, whatever you do in dux:

- **Deleting the agent** leaves both where they are. Its delete dialog has no worktree or
  branch box and says both stay, and `dux agents rm` refuses `--delete-worktree` and the
  flags that delete a branch for it before asking anything.
- **Deleting or removing its project** keeps it, and the delete dialog names it among what
  stays (see [Managing a project](#managing-a-project)). So does a factory reset with
  `dux config reset --all`.
- **A create that fails** in your worktree leaves it as it was.

### A worktree dux cannot tell who made

Sometimes dux cannot tell whether it made a worktree: one inside its `worktrees/`
directory that it has no record of making, such as one you added there yourself with
`git worktree add`, or one reached through a link into or out of that directory. A worktree
kept from a dux that did not yet keep these records, such as one whose agent you deleted
and whose worktree you kept, has no record either, so dux cannot tell who made it. dux says
so and starts no agent there. If the worktree is yours, move it out of dux's directory with
`git worktree move`, then try again. The worktree manager lists one in its project's folder
as a worktree dux cannot tell who made, never as one of its own.
Removing it there asks first: the question says dux cannot tell who made it, how many
uncommitted files it holds, that removing it deletes them, and that its branch stays,
because dux deletes only branches it knows it created.

The same goes for a worktree inside an agent's worktree under a plain name, as above. Removing
one never deletes its branch: its confirmation has no branch box, and
`dux projects worktrees rm` refuses `--delete-branch` for it.

A worktree reached through a link, one elsewhere in dux's `worktrees/` directory, or, while
dux cannot read its own records of the worktrees it made, one that looks like yours or lies
in its project's folder there, is one dux cannot tell who made too. So is one inside dux's
`worktrees/` directory at a path where dux once made a worktree that is gone, and one whose
folder does not answer when dux looks. Outside that directory, a worktree you put where dux's
was is yours once dux has seen that its folder is not the one dux made. dux starts no agent
in a worktree it cannot tell who made. The worktree manager removes one in the project's
folder in dux's directory, one where dux made a worktree once included, after the
confirmation above and keeping its branch; any other only once its folder is gone, as the
next paragraph says.

Once the folder of a worktree dux cannot tell who made is gone, anywhere in dux's
`worktrees/` directory, the worktree manager lists it saying so and offers to remove it.
Removing any worktree whose folder is gone, dux's own included, only deletes git's own
entry for it: the folder may be on a disk that is not mounted, so nothing in your folders is
touched, its confirmation has no branch box, and its branch stays. dux looks once more right
before it deletes the entry, and refuses if something is at the path again.

Every surface lists each worktree dux cannot tell who made apart from dux's and yours, and
says why dux cannot tell: the browser's manager and the terminal UI's picker under a heading
of their own, the terminal UI's manager with a note on the row of one it can remove and the
rest under a heading of their own, and `dux projects worktrees ls` in its `MADE BY` column.

### Deleting a worktree, and its branch

The browser's **Worktrees** dialog doubles as a manager: an unused worktree's `⋯` menu
offers **Delete worktree…**. The terminal UI has the same manager as the
`manage-worktrees` palette command, and the command line has `dux projects worktrees rm`.
The project picker in front of the terminal UI's manager labels each project with how many
worktrees it has. Your own worktrees are never offered for removal: both managers list them
only to start an agent in, and `dux projects worktrees rm` refuses one.

This is the terminal UI's manager: free worktrees on top, then your own, then the ones an
agent or something else is holding, each row naming its branch and saying whether there is
uncommitted work in it. Worktrees dux made that this project does not remove, because dux
made them for another project of the same repository or they lie outside dux's
`worktrees/` directory, sit under a heading of their own, each saying why.

![The terminal UI worktree manager listing one removable worktree, then spike-login under Your Own Worktrees, then two held by an agent, each with its branch and an uncommitted-changes note.](/screens/tui-worktree-manager.png)

> [!CAUTION]
> Deleting a worktree removes the directory from disk. The confirmation names the branch
> and the full path, and says specifically when there are uncommitted changes to lose. It
> also offers to delete the branch, **ticked by default**; untick it and the branch
> survives. A worktree dux cannot tell who made has no such box, and its branch always
> stays. If git refuses the deletion, dux reports the branch as still there with git's
> own reason.

A worktree with another filesystem mounted at or inside it is refused the same way, naming
the mount, because git would delete everything on it: unmount it and try again. Deleting an
agent with its worktree and removing a project refuse the same way, before anything is
ended: the agent's tabs, terminals and startup command keep running and the agent stays in
the list. Removing a project refuses whole, so none of its agents is ended either.

![The terminal UI confirmation for deleting a worktree, naming the path, warning about the uncommitted changes, and offering a ticked checkbox that also deletes the branch.](/screens/tui-worktree-delete-confirm.png)

Worktrees that cannot be removed are listed but unselectable, because removing one from
under a session leaves it broken. The groups differ a little per surface.

In the terminal UI:

- **Your Own Worktrees:** the worktrees you made. Pick one an agent can start in for
  **New agent in this worktree…** or **Copy path**; one it cannot says why on its row.
- **dux Cannot Tell Who Made These:** the worktrees dux cannot tell who made and does not
  remove, each saying why.
- **Held By An Agent:** a worktree an agent holds. Delete the agent instead. The row reads
  **held by an agent**, and adds `in use:` and what is using it only when something
  besides that agent is using the folder as well, such as a terminal open in it.
- **Also in that group:** a worktree something else is still using (an agent being created
  in it, a terminal open in it, the CLI of an agent you just deleted still stopping, a
  standalone agent working inside it). Its row says `in use:` and what is using it.
- **Being Removed:** a worktree whose agent was just deleted, until it is gone. It cannot
  be removed a second time.
- **Left Over After A Delete:** a folder git let go of when its worktree was deleted, but
  that could not be deleted because something kept writing into it. The row names the
  branches kept because of it. Pick it for **Copy path** and **Delete folder…**.

In the browser the same cases are three groups: **Already has an agent**, **In use** (each
row says what is using it) and **Being removed**, plus **Left over after a delete**. Every
worktree dux cannot tell who made sits in a group of its own there, while the terminal UI
lists one it can remove among the others, with a note on its row.

A worktree a program dux started elsewhere is still working in (a terminal you `cd`'d
there, a helper another agent's CLI left behind) is not deleted on the spot. On both
surfaces, deleting it from the manager, or deleting its agent with the worktree, asks
instead: the question names each program and what it runs under, and offers **Stop and
delete** or **Keep** (**Keep the worktree** in the browser). Stopping asks the named programs dux still finds there to exit, waits
up to `stop_programs_wait_seconds` (5 seconds by default), force-stops what is left and
removes the worktree. It is refused while another device drives the agent or terminal a
program runs under, and a device that lost its connection while driving it is named so
you can stop and delete anyway; the full rules are in
[What a delete with the worktree waits for](/docs/web-agents#what-a-delete-with-the-worktree-waits-for).

> [!IMPORTANT]
> When a delete leaves its folder behind, dux keeps the branches it was going to delete,
> because the folder still holds their files. **Delete folder…** confirms first and offers
> the kept branches too; a branch that has moved since is kept. The rules are in
> [When something keeps writing into the worktree](/docs/web-agents#when-something-keeps-writing-into-the-worktree).

Either manager is how you remove a branch belonging to a worktree that has no agent. For a
worktree that does have one, the agent's own delete dialog is the place: it names the
branch, says whether it predates the agent, and offers to remove it there and then. Once
the worktree is gone neither surface can reach the branch, and `git branch -D` is the way.

## Managing a project

Everything you can do to a project lives in one list per project. In the terminal UI, run
`manage-projects`: it lists every project with its agent count, its base branch and its
folder (a missing folder gets a warning sign), plus any **orphaned group**, agents whose
project record is gone, shown by a short id. Pick one and its actions open, headed by the
project's name, its folder, its base branch and the branch the folder is on right now:

- **New agent…**, **New agent from PR…** (only with GitHub integration on),
  **Worktrees…** and **New terminal at the project root**
- **Pull project**, **Check out default branch…** and **Change base branch…**
- **Project info…**, a read-only page of the project's settings and counts
- **Default provider…**, the auto-reopen toggle, **Startup command…** and
  **Environment…**
- **Startup command logs for all agents…**
- **Delete project…** and **Remove project…**

**Delete project…** and **Remove project…** differ in what happens to the worktrees:

- **Delete project…** removes the project and every agent's record at once, then each
  worktree dux made for its agents in the background, the same way deleting one agent
  with its worktree does: each one waits for its agent to stop and for anything still
  running in it. A worktree you made yourself stays as it is, branch and all. So does a
  worktree dux made with another worktree inside it, whether you made that one or git
  simply knows about it: dux never deletes a folder that would take a worktree with it.
  Move the inner one out with `git worktree move` (or remove it with
  `git worktree remove`), then delete the outer folder yourself if you still want it gone.
  One status follows the whole delete and, when it ends, says how many worktrees went and
  names each one it kept or could not remove, and why.

  Before you confirm, the dialog asks git which worktrees the delete removes and which
  commits go with them, and its delete button waits for that answer. If dux could not ask,
  the dialog says so and why, and lets you ask again: the browser offers **Retry**, and in
  the terminal UI the delete button turns into **Ask again**. Once git has answered, the
  dialog counts the worktrees it will remove and names the ones it keeps (the terminal UI
  lists each under its own heading), and in red it says what goes with them:

  - **Uncommitted files:** for each worktree it removes, how many files are not committed,
    counted as the agent delete dialog counts them. The dialog says it is still looking
    while git counts, and says so when git could not look; a worktree with every file
    committed gets no line. The delete button does not wait for these counts.
  - **Commits:** for each agent whose branch goes with its worktree, how many commits on it
    are on no branch that stays and no remote. A commit that two branches leaving together
    both hold is counted with each. The delete removes only the branch dux created for an
    agent (an agent whose own delete was already under way goes by the answers you gave
    that delete), so an agent whose branches all stay gets no line. When dux cannot tell
    whether a branch goes, or git cannot count, the dialog says so for that agent and why,
    rather than staying quiet: check that agent's branches before you delete. The whole look
    gets ten seconds; for an agent it has not counted by then, as on a slow disk, in a very
    large repository or with a git that does not answer, the dialog says it ran out of time
    for that agent. A branch that another delete in the same repository removes counts as
    going while that delete runs, whether it deletes another project, one of its agents, or
    a worktree or left-over folder in the worktree manager. So does the new branch of an
    agent being created in the repository, until the create ends, since a create that fails
    deletes the branch it made. While such a delete has not yet settled which branches it
    removes, or an agent is being created on a branch whose name dux picks along the way (a
    generated name, or one from a pull request), the dialog says it could not count for an
    agent whose commits that could change, and why. It asks git again whenever any of this
    changes, except for a change dux found, within the last ten seconds, to be in another
    repository. So while something is being deleted or created in another project that
    shares no repository with this one, the dialog may look again every few seconds.

  ![The browser's Delete project dialog for a project with four agents: a yellow callout saying three of dux's worktrees are deleted and the worktree you made stays, and a red callout counting the uncommitted files in two worktrees and the commits only one agent's branch holds.](/screens/project-delete-dialog.png)

  ![The terminal UI's Delete Project dialog: the worktrees that are deleted and the one that is kept, listed under their headings, then in red the uncommitted files in two worktrees and the commits only one agent's branch holds.](/screens/tui-project-delete-confirm.png)

  On the command line, `dux projects rm --delete-worktrees` tells the same before it asks,
  and with `--yes` too: the worktrees it deletes and the ones that stay, the uncommitted
  files, and the commits.

- **Remove project…** forgets the project and its agents and leaves every worktree on
  disk.

If an agent is still being created in the project when you confirm a delete, it waits for
the creation to finish (up to the top-level `removal_wait_seconds`, 120 seconds by
default) and takes the new agent along. No new agent can be created in a project while it
is being deleted.

Moving around the list:

- **Coming back:** anything you open from the list comes back to it when it closes,
  whether you cancel it, close it or save it: the questions, Project info, the settings
  editors, the worktree manager and the startup command logs.
- **The close key** on the list goes back to the project list, and a second press closes
  it. The help overlay names it.
- **An orphaned group** offers **Remove project…** and nothing else, which clears those
  agents' records and leaves their worktrees on disk.
- **A missing project folder:** the rows that need it (a new agent, the project terminal
  and changing the base branch) are shown as unavailable and say why.

The browser has the same actions in each project's `⋯` menu.

Every project palette command still works on its own. With an agent selected it acts on
that agent's project; with no agent selected it opens the project list first and acts on
the one you pick. `copy-path` does the same: the selected agent's folder, or the picked
project's.

## Forking an existing agent

Forking starts from an existing agent rather than a project. In the browser, that agent's
`⋯` menu and **Fork agent…**; in the terminal UI, select the agent and run `fork-agent`.

dux creates a new worktree branched from the source agent's current `HEAD`, then copies
the uncommitted and untracked changes across, so the fork starts where the original is
right now. Fork at a decision point to explore two approaches to the same problem.

> [!WARNING]
> Files matched by `.gitignore`, submodule and embedded-repository contents, and empty
> directories do not travel. Neither do edits hidden with `assume-unchanged` or
> `skip-worktree`, which are invisible to git status.

## Running a standalone agent

Everything above creates a branch and a working copy. A **standalone agent** works right
in a folder instead and edits the files there, with no git needed. To talk to an agent
without any folder in mind, give it a name and dux makes a new folder for it. Or pick a folder you already
have: a scratch directory, a notes folder, a pile of downloads to sort, or a repository you
want worked on in place.

This is the browser, with a standalone agent in a folder you chose that has no git repository.

![A standalone agent in the browser sidebar showing a chosen folder it runs in, with the changes panel saying the folder has no git repository.](/screens/sidebar-standalone.png)

And this is the terminal UI, where the star and the folder replace the project a managed
agent would name, and the changes panel stays quiet for a chosen folder with no git repository.

![The terminal UI with a standalone agent in a chosen folder selected: its row carries a star over the folder path, and the changes panel says the folder has no git repository.](/screens/tui-standalone-star.png)

Every way in asks first for one thing, the agent's name:

- **In the browser:** **New standalone agent…** from the launcher's **▾** menu, the
  **Start something new** dialog or the app menu's New submenu, and **Add standalone
  agent…** at the bottom of the New agent project list, for when you went looking for a
  project and none fits.
- **In the terminal UI:** a key anywhere in the agents pane, a key inside the "New agent in
  project" chooser too (so you can change your mind once you are already there and no
  project fits), and the `new-standalone-agent` palette command. The `?` help overlay names
  the keys, and you can rebind them under `[keys]` in `config.toml`.

> [!NOTE]
> Once you start filtering inside the chooser, the key that still works is a modifier
> chord, because plain letters go into the search box. GNU Screen's flow control can
> swallow that chord before dux ever sees it; the palette command still works there, and
> so does rebinding the key to something your terminal passes through.

### Starting with only a name

The name box opens empty, or with a generated two-word name when
`enable_randomized_pet_name_by_default` is on; keep it or type your own. Under it is the
same pet-name checkbox as in [Naming an agent](#naming-an-agent), on both surfaces: it
starts ticked when that setting is on, ticking it fills in a fresh pet name, and
unticking it clears a name it filled in but keeps one you typed. Under the name dux says
where the agent will run, following what you type: a new folder named after the agent in
your standalone agents folder, `agents` inside dux's own folder (beside `worktrees`)
unless you set `standalone_agents_directory` under `[defaults]` in `config.toml`. Confirm,
and dux creates that folder and starts the agent in it.

![The New standalone agent dialog in the browser: a name box, the line saying where dux will create the folder, the Use randomized pet name checkbox, the provider, and the button that leads on to an existing folder or project.](/screens/standalone-name-step.png)

![The terminal UI's first step of a standalone agent: a name box, the line saying where dux creates the folder, and the way through to an existing folder or project underneath.](/screens/tui-standalone-name-step.png)

- The name follows the same rules as any agent's name, and it is required, because it
  names the folder. A `/` in it becomes a `-` in the folder's name.
- A name whose folder is already there is refused: "A folder with that name is already
  there. Pick another name." Nothing is created and what is there is left alone. The one
  exception is a folder dux created for a start that was interrupted before the agent
  existed: while it holds nothing but its `.dux-agent-folder` file and nothing is using
  it, dux uses it again.
- A name whose folder already belongs to another agent, running or stopped, is refused
  with that agent's name, even when the folder itself is gone.
- The folder is a plain folder: dux does not make it a git repository.
- Renaming the agent later never moves or renames its folder.

The same command line create is `dux agents add --new-folder --name <name>`.

### Choosing the provider

A standalone agent has no project to take a provider from, so in the browser the dialog
asks: a **Provider** field sits under the name, in both the name box and the folder step,
and it starts on your global default. Pick another and the agent runs that provider. Going
back and forth between the two steps keeps your choice. The terminal UI asks right after
the name, in a short list of your configured providers with the global default selected,
so pressing on keeps today's behavior; closing the list creates nothing. With only one
provider configured it does not ask. The command line takes a `--provider` option on
`dux agents add`.

A provider whose command dux cannot find is flagged in that list and in the dialog's
**Provider** field with the same warning you see everywhere you choose a provider; it
stays selectable. A project's agents start the project's provider, and when that
provider's command is missing, the step where you confirm a new agent, a fork, an agent
from a pull request or an agent from a worktree says which provider will start and warns
about it (the terminal UI names the provider there in every case). See [When a provider's command is not installed](/docs/custom-agents#when-a-providers-command-is-not-installed).

### Using a folder you already have

Below the name box, **Use an existing folder or project…**, a button under the field,
opens the folder browser instead. In the browser, the **New standalone agent**
button at its top returns to the name box. Any folder is accepted: it does not have to be a git repository, and dux
initializes nothing in it.

### Starting in a project's folder

Often the folder you are after is one dux already knows: a project's. So the picker lists
your projects above the folder browser, each with its name and its folder. Pick one and
the browser goes to that project's folder, exactly as if you had browsed there yourself.
It is only a shortcut: you can still browse on to somewhere else.

With no projects there is no list, and the picker is the folder browser alone.

In the browser the list is headed **Your projects**. Picking a row selects that folder,
ready for **Create agent**.

![The New standalone agent dialog: three projects listed over the folder explorer, one picked so the explorer shows its folder as the place the agent will run, and one greyed out with the reason beside it.](/screens/standalone-project-shortcuts.png)

In the terminal UI the project list sits on top and has the keys when the picker opens.
It has its own search, and one key moves between the list and the folder browser; each
half's footer names the keys it takes, or just the one that reaches it. Picking a project
moves the folder browser there and hands it the keys, so you finish the way you would
after browsing by hand.

![The terminal UI standalone agent picker: a project list on top with one project greyed out with the reason beside it, a line saying only the folder is used, and the folder browser underneath.](/screens/tui-standalone-project-shortcuts.png)

> [!IMPORTANT]
> A shortcut uses the project's **folder only**. What you get is an ordinary standalone
> agent, not one of the project's agents:
>
> - The project's environment variables are **not** used. The agent gets the global
>   `[env]` and what [`[agent_environment]`](/docs/configuration#which-variables-an-agent-inherits)
>   lets through, and nothing else.
> - The project's startup command does **not** run.
> - There is no branch and no worktree: the agent works directly in the project's own
>   folder, on whatever is checked out there.
>
> For an agent that has all of those, [create one in the project](#creating-a-new-agent-from-scratch)
> instead.

A project that cannot be picked stays in the list, greyed out, and says why:

- **already has an agent:** the folder is the working copy of an agent dux manages, which
  happens when the project was added from a worktree an agent works in.
- **folder missing:** the project's folder is not on disk.

### Naming a standalone agent

In a folder you picked, both surfaces then ask what to call the agent. The name is
optional there, so this question has no pet-name checkbox, and backing out of it creates
nothing and leaves the folder untouched.

- **Empty:** the agent is named after the folder, turned into a valid agent name (`My
  Notes! (2026)` becomes `My-Notes-2026`). A folder with nothing usable in its name gives
  `standalone-agent`. The same happens when you clear the name later when renaming.
- **Typed:** it follows the same rules as any agent's name, even though no branch is
  created: nearly any name git accepts for a branch, with spaces becoming dashes as you type.
  See [Naming an agent](#naming-an-agent).

What a standalone agent does not have:

- **No branch and no worktree.** On disk, dux creates the folder of one started with only
  a name, and in it a small hidden file, `.dux-agent-folder`, that marks the folder as the
  one dux created. In any standalone agent's folder, a file you drop on the agent lands in
  a hidden upload directory dux creates there (see below).
- **No project.** It sits among your other agents, told apart by the `✷` star over its
  folder on the row's second line. A standalone terminal wears the same star.
- **No branch features.** Pushing, pulling, forking, pull-request detection, creating an
  agent from a pull request, and branch renaming are about a branch dux manages, so those
  actions are absent rather than offered and refused.
- **No startup command and no project environment.** Both are project-scoped. A
  standalone agent gets the global `[env]` and what `[agent_environment]` lets through,
  and nothing layered on top.

Everything else is there: the embedded terminal, agent tabs, companion terminals, the
in-browser editor, file drops, renaming, the resource monitor, auto-reopen, and pull
requests you attach by hand (named by link or `owner/repo#123`, since the agent has no
repository of its own).

### What happens to the folder

dux remembers which folders it created. That, and nothing you send it, decides what
deleting the agent may do with the folder.

![The Delete agent dialog for a standalone agent whose folder dux created: the Also delete its folder box ticked and naming the folder, with a warning that the two files in it will be deleted with it.](/screens/delete-agent-folder.png)

> [!WARNING]
> **A folder dux created** goes with the agent unless you keep it. The delete dialog
> offers **Also delete its folder**, ticked, naming the folder and, when it holds
> files, saying how many: they are deleted with it. Untick it to keep the folder. While
> another agent uses the folder, or a folder inside it, it stays: the dialog has no box,
> names that agent, and keeps the folder even if that agent is gone by the time you
> confirm, and the agent left there counts the folder as one you chose, so dux never
> deletes it later. Outside the dialogs it goes too: `dux agents rm` deletes it unless you
> add `--keep-folder` (its question names the agent that keeps it, and says so when it
> could not learn who uses it), and a factory reset deletes it. dux deletes it only once
> the agent and everything it started there have
> stopped, and only while the folder at that path is still the one it created. If something
> else has been put there since, if another agent or a project has moved in, if a program
> is still working in it, or if dux cannot tell, it is kept and dux says why. If dux quits
> before the agent has stopped, it finishes the deletion the next time it starts.
>
> dux never deletes inside another filesystem mounted in the folder. On Linux that
> includes a second mount of the same disk (a bind mount), and where dux cannot tell
> whether anything is mounted in the folder it keeps the whole folder and says so. On
> macOS dux cannot tell a second mount of the same disk inside the folder from the folder
> itself, and deletes what it shows: unmount it before you delete the agent. A read-only folder of yours inside it is made writable so it can
> be deleted, and gets its old permissions back if the deletion stops before deleting it.
> If the deletion stops part way, dux says where it stopped and how many files are left,
> and does not try again.

dux tells the folder it created from any other by the hidden `.dux-agent-folder` file it
writes into it, which holds a random mark dux also keeps in its records. You can see the
file in the folder; it says what it is for. Delete it and dux keeps the folder whatever
happens to the agent. The delete dialog's file count leaves it out. When dux keeps a
folder it created, because you unticked the box or because it could not delete it, it
removes that file: the folder is yours from then on.

> [!IMPORTANT]
> **A folder you chose** is yours alone. dux does not create it, move it or remove it,
> ever.
>
> - Deleting the agent removes dux's own record and nothing else. The delete dialog says
>   so: there is no checkbox for the folder.
> - Asking to delete it anyway (`dux agents rm --delete-folder`) is refused, and nothing
>   is deleted, the agent included.
> - A factory reset skips the folder too.

Things do get written *inside* either kind: the agent works in it, a dropped file lands in
it, a commit writes to its repository.

A file you drop onto a standalone agent is saved in a hidden upload directory inside the
folder. In a folder you chose, dux never cleans up, so that directory stays there after
the agent is gone. Remove it yourself if you do not want it.

### The changes panel follows the folder

With no branch, the changed-files panel is driven by the folder. When the folder is
itself a git repository's top level, the panel works as it does anywhere: changed files,
diffs, staging, committing. Pushing stays out, because it publishes a branch. A commit
made from the panel runs that repository's own git hooks.

When **dux created the folder** and it has no git repository, the Changes pane on both the
browser and the terminal UI lists the folder's files and folders under one **Files** group,
drawn the same way new files appear in the git list:

- **Folders stay folded** and are read one level at a time only when you open them.
- **Symbolic links** show up as a single row and are never followed.
- **`.dux-agent-folder`** is hidden from the list and cannot be deleted from it.
- **Opening a file** shows it as newly added on both surfaces (and in the browser, you can
  also open it in the code editor from its row menu).
- **Discard** asks for confirmation and then permanently deletes the file, folder, or
  symbolic link from disk (unlinking a link never touches what it points at).
- **Git-only actions** (stage, unstage, commit, push, pull) are absent, not disabled, on
  both surfaces.
- **Refreshing runs only while the pane is on screen.** While that agent's Changes pane is
  visible, the list and any open folders refresh on their own; when the pane is hidden, dux
  does not read the folder. If the folder becomes a git repository later, the pane switches
  to the git changes list on its next refresh.

When **you chose a folder** that is not a repository, or when any standalone folder cannot
be used as a git repository for another reason, the panel is quiet and says which quiet it is:

- The folder you chose has no git repository at all.
- The folder sits **inside** a repository rooted somewhere else.
- dux could not consult git. Nothing is guessed and no change is written.

In the browser, a quiet panel keeps its header and its `⋯` menu, so you can still hide it or
open the folder in the editor. Its git items stay in that menu greyed out with the reason,
because they are the folder's own and come back once it is a repository. Pushing and pulling
are not among them: they stay absent, as above.

![The Changes pane of a standalone agent in a chosen folder with no git repository, its menu open: Commit and Refresh changes greyed out under a line saying the folder has no git repository, and Hide Changes pane still available.](/screens/changes-quiet-menu.png)

> [!WARNING]
> The middle case is quiet on purpose. Git answers questions by walking up parent
> directories, so showing changes there would show, stage and commit to that other
> repository. Point an agent at the repository's top level, or add it as a project, to
> work with its changes.

A folder that becomes a repository later is noticed on the next refresh (or the next time
the panel opens).

### Several standalone agents in one folder

A folder can hold several standalone agents, and a symbolic link to it is the same
folder. Starting, stopping or deleting one leaves the others running, and each tab of a
provider whose conversations dux tracks keeps its own conversation. A provider dux does
not track continues "the last conversation" per folder, so a tab of one in a shared
folder continues only while no other agent there has run that provider, or another
provider that runs the same command or CLI; otherwise it starts a new conversation, and
dux says why when you start the agent or the tab again, and when it reopens at startup.

A start that would continue a conversation may wait up to five seconds for a slow
folder, such as one on a network drive, then goes ahead with what dux last knew of it.
If that folder stays silent for ten seconds, or dux could not look at it at all, dux
names it and says what to check. Stopping, closing or deleting the tab or the agent
while its start waits cancels the start.

The agents share the folder's files: their Changes panes show the same changes, and git
run from one changes what the others see. Each agent's row is still driven from one
device at a time, but nothing keeps one agent from writing where another works.

A managed agent's worktree is the one folder a standalone agent cannot use, because a
worktree goes with its agent. To give several agents their own copies of a repository,
add it as a project instead: agents there each get their own worktree, and
[tabs](/docs/agent-tabs) too.

## Choosing a provider at creation time

Every agent is tied to one provider. At creation, dux uses the default configured for
that project:

```toml
[[projects]]
id   = "a4f3..."
path = "$HOME/projects/web-app"
name = "web-app"
default_provider = "claude"
```

With no project-level default, dux falls back to the global default. So does a standalone
agent, which has no project, unless you pick a provider for it when you create it in the
browser or with `--provider` on the command line:

```toml
[defaults]
provider = "claude"
```

All three levels are editable from either front end:

- **Terminal UI:** the `change-default-provider`, `change-project-default-provider`, and
  `change-agent-provider` palette commands.
- **Browser:** the global default is the **Default provider for new agents** row in
  **Preferences…**, a project's default lives in **Project settings…** on its `⋯` menu,
  and an agent's provider in **Change agent provider…** on its own `⋯` menu. A single tab
  is retargeted with **Change provider…** on the tab's `⋯` menu.

Swapping an agent's provider never yanks a running session out from under itself. It
takes effect the next time that tab launches.

## Auto-reopening agents on startup

Agents are persistent. Quit dux and reopen it, or start it again after a crash, and every
tab that was running comes back by itself if `auto_reopen_agents` is on. A tab of a CLI
whose conversations dux tracks ([supported agents](/docs/supported-agents) lists them)
reopens its own conversation; any other provider comes back only in an agent's first tab,
and only when it has `resume_args`. A tab you stopped, or whose program exited cleanly,
stays stopped, and a tab whose conversation another tab already has shows its card
instead of starting. The global setting is the main switch: while it is off nothing comes
back. A project, or a single agent, can then opt out:

```toml
# Global switch: off by default, and nothing reopens while it is off
[ui]
auto_reopen_agents = true

# Per-project opt-out stored in config.toml
[[projects]]
id   = "a4f3..."
auto_reopen_agents = false
```

Toggle every level without editing the file. In the terminal UI,
`toggle-project-auto-reopen-agents` flips the selected project's setting and
`toggle-agent-auto-reopen` flips a single agent's. In the browser, the global switch is a
**Preferences…** row, the project one is in **Project settings…**, and an agent's own is
**Enable agent auto-reopen** or **Disable agent auto-reopen** on its `⋯` menu, whichever
the agent's state calls for. From a shell, `dux projects set
<project> --auto-reopen` or `--no-auto-reopen` and `dux agents set <agent> --auto-reopen`
or `--no-auto-reopen` do the same. Changes take effect the next time dux starts.

If an agent's provider command is not found at reopen time, the worktree is left intact
and the error is reported. The agent still appears in the list, and you can reconnect it
once the CLI is available.

A slow folder holds up dux's start, or a config reload, for about two seconds at most.
An agent whose folder has not answered by then stays in the list, stopped, and its project
shows no branch yet; as soon as the folder answers, the tabs that would have reopened
start and the project shows its branch, without restarting dux. A cold disk or a large
repository is only that: slow.

After ten seconds without any answer, as on a network drive that stopped responding, a
warning on the status line or a toast says which folder is silent and what to check. It
goes away once the folder answers, and a later start where the folder answers says nothing.

While a folder does not answer, whether since the start or not, the rest of dux keeps
working: other agents start, stop and are deleted, and a config reload keeps what dux last
knew of the silent project. A deletion left unfinished in that folder waits until it
answers. A terminal opened in a silent folder is refused and says which folder to
reconnect; one whose folder is slow to answer opens, says so after ten seconds, and enters
the folder once it answers. A terminal never starts in another folder instead.

dux never deletes files another agent or project may be working in. When one of their
folders does not answer while dux deletes a folder, the files stay unless what dux last
knew of that folder shows it is somewhere else. Deleting something on the silent drive
itself ends with the files kept; when the drive stops answering halfway through a
deletion, dux says so and, once the drive answers, says how the deletion ended. Each
time, dux says which folder to reconnect. The command line's factory reset deletes
nothing while a folder dux has never learned about does not answer.
