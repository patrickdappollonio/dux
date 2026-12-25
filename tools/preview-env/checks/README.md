# Browser checks

A suite of scripted checks that drive the web UI in a real browser against the
preview container and say, one line per check, whether a behaviour still holds.
They are the checks that would otherwise be re-scripted by hand after most web UI
changes: dialog shapes and focus, the discard question, the New agent create
and its wait, toasts on a phone, the Delete agent pill, the macro picker, the
phone editor, Preferences and the browser's Back, and one driver at a time.

What it is not:

- **Not a replacement for unit tests.** The web's vitest suite and the Rust
  tests are still where a behaviour is pinned first; a check here covers what
  only a real browser shows (layout, focus across real events, history, a second
  device, what goes down a socket).
- **Not the docs screenshots.** Those are `../screens/` and `reshoot.sh`: a scene
  makes a picture for the docs, a check makes a verdict and keeps no picture
  unless it failed.
- **Not the CI journeys.** `crates/dux-journeys` runs container journeys in CI.
  This suite runs locally only, against the local preview container.

## Running it

From the repository root:

```bash
tools/preview-env/checks/run.sh                       # every check, on a brand-new stack
tools/preview-env/checks/run.sh one-driver            # one check, by name, on a brand-new stack
tools/preview-env/checks/run.sh form-discard macro-picker
tools/preview-env/checks/run.sh --reuse one-driver    # on the stack that is up, as it is
tools/preview-env/checks/run.sh --reuse --reseed      # on the stack that is up, put back to the seed first
tools/preview-env/checks/run.sh --list                # names and what each protects
```

It runs against the preview at `http://127.0.0.1:8790`. `DUX_PORT` moves it, as
for every script here; a second stack beside the first needs a compose project
of its own as well, so name both:
`COMPOSE_PROJECT_NAME=b DUX_PORT=9000 tools/preview-env/checks/run.sh`.

There are two ways to run it:

- **On a brand-new stack, the default.** The run removes the stack's container
  and its volumes (`docker compose down --volumes` for this compose project, so
  for the default project the `dux-preview` container and everything in it) and
  brings up a new one with empty volumes. dux then starts the way a person's
  first start does, writing its config from nothing, and the seed builds the
  workspace from nothing before the first check. This is how a run says what a
  person would see, so use it before committing and for any verdict you report.
  It takes about a minute more than a reused stack. The stack is left up
  afterwards, seeded, for `--reuse`.
- **On the running stack, `--reuse`.** For iterating on one check: the run keeps
  the stack that is up and its workspace, restarts it only when it must (below),
  and seeds it only when it is not the seeded one. `--reseed` puts it back to the
  seed whatever it looks like, and goes only with `--reuse`.

`run.sh` takes care of the rest:

- **The build.** The web UI is compiled into the dux binary, so a check says
  something about your working tree only when the preview runs a binary built
  from it. Every run therefore builds the release binary from this checkout
  first (`cargo build --release --bin dux`, a fraction of a second when nothing
  changed). When the build fails the run stops there with the build's own
  error, and no check runs against the binary already in the preview.
- **The preview.** A brand-new stack is brought up with
  `tools/preview-env/up.sh --restart` in screenshot mode (`DUX_SCREENS=1`: the
  stand-in `gh` and the `opencode` alias the seed needs). With `--reuse` the
  runner compares the binary the container runs with the one just built (by
  their SHA-256), and restarts the preview the same way when they differ, when
  nothing answers, or when the preview is an ordinary one rather than the
  screenshot one. A restart keeps the volumes and takes about ten seconds; an
  up-to-date build and preview cost a second or two. Before the first check it
  prints the build it checks, for example
  `>> checking dux 0.1.0, binary sha256 48cd6f47abde, built from ceb4b448 with uncommitted changes`.
  It never builds or pulls an image. It leaves the
  preview in screenshot mode;
  `DUX_SCREENS=0 DUX_NO_TAILSCALE=1 tools/preview-env/up.sh --restart` turns it
  back into an ordinary one.
- **The image, the first time.** The preview image (`dux-preview`) must already
  exist: `docker image ls dux-preview` lists it. When it does not, the runner
  stops and says so. Building it is a plain `tools/preview-env/up.sh`, which
  downloads a base image and its packages, so ask the project owner before
  running that.
- **Docker access.** The scripts run `docker` directly when this shell can, and
  fall back to `sg docker -c` by themselves when the user was added to the
  `docker` group without logging in again.
- **The workspace.** Before the first check, the runner asks whether the
  workspace is the seeded one and carries nothing a check left behind: the six
  seeded agents and no others, every tab running, `refactor-cache` with its
  three tabs and every other agent its one, no terminal docked under an agent, no terminal row with more than one tab,
  the folder agent's folder present, both terminals up, no agent
  with a commit of its own, no branch named `checks-…` in the project, and no
  copy of the config file a check set aside. If it is, the run starts at once.
  If not, it says why, puts back what a check can leave (it deletes the extra
  agents with their working copies, closes their extra tabs and docked terminals, the `checks-…` branches and the agents' own
  commits, and restores the config file) and runs the scenes' seed
  (`../screens/seed.js`) without the pull-request step, which takes about half
  a minute. It does so on a brand-new stack too (empty volumes, or a recreated
  container that lost the folder agent's folder): what is not there yet is
  created, not cleaned up. `--reseed` does all of that whatever the workspace
  looks like.
- **The browser.** `CHROME=` picks it, as for `reshoot.sh`; otherwise the same
  discovery runs. One browser per kind of device is launched for the run and
  every device a check opens is a fresh context in it, with a temporary profile
  removed when the browser closes.
- **Stopping it.** Ctrl-C (or a SIGTERM, or a crash of the runner) closes the
  check's pages, runs its clean-up and closes the browsers, which removes their
  temporary profiles, before leaving. A second Ctrl-C leaves at once; whatever
  that leaves in the workspace is put back at the start of the next run. A
  runner killed outright (SIGKILL) can do none of this: the workspace is still
  repaired by the next run, but its headless browsers keep running, with their
  profiles in `/tmp/puppeteer_dev_chrome_profile-*`, until you stop them.

Each check puts back what it changed, so runs go back to back with no clean-up
(`new-agent-wait`, for one, puts the config file back byte for byte, pass or
fail). Between checks the runner waits until the server has let go of every
pane the check's devices drove, so the next check never meets its take-over
card. A run of every check takes about 100 seconds on the development machine
once the workspace is seeded; a brand-new stack adds about a minute for the
bring-up and the seed (one check took 70 seconds on a brand-new stack against
10 on a reused one).

## The checks

| Check | Device | What it protects |
| --- | --- | --- |
| `dialog-shapes-computer` | computer | On a computer a confirm, a form, a picker and a report each float as a card, focus the safe button, the first field, the search field or Close on open, and close on Escape with focus back on what opened them. |
| `dialog-shapes-phone` | phone | On a phone a confirm is a small card with its two buttons side by side; a form, a picker and a report cover the screen with the close in the title row, a footer on the bottom edge and no text field focused; the close control hands focus back to what opened them. |
| `dialog-callouts-phone` | phone, 390x480 | A dialog's statement about its action is a callout of the right kind, red for what a confirm loses and yellow for a caution, read by a screen reader with its kind first, and the buttons stay in view on a 390x480 phone: the save conflict for a file changed on disk (red, the fact outside it) and for a file deleted (yellow). |
| `form-discard` | computer | A form with nothing changed has its Save disabled with a reason and closes on Escape at once; with an edit, Escape asks "Discard unsaved changes?" and Keep editing keeps the text and puts focus back in the field. |
| `editor-dialog-backdrop` | computer | On a computer a dialog opened inside the editor (New file) has its own backdrop and closes on a press outside it, leaving the editor open. |
| `focus-across-resize` | computer | With a form open, resizing the window 1440 → 700 → 1440 keeps focus inside the dialog, and a typed letter lands in its field. |
| `new-agent-create` | computer | New agent: with the create held, three Enters send exactly one POST /api/v1/sessions; an existing branch's name raises "Attach to existing branch?", and Cancel, Escape and the browser's Back each return to the form with the name kept. |
| `new-agent-wait` | computer | New agent: after a config reload sets server.new_agent_request_timeout_seconds to 3 on an open page, a held create frees the form after 3 seconds with the name kept and a warning naming 3 seconds, and a late 502 replaces that warning with one saying it is not known whether the agent was created. |
| `phone-toasts` | phone | On a phone a toast starts below the lowest top chrome on the hub (the agents list's header, with its Sort and search, included), on an agent pane (header and action flap) and under a full-screen dialog's title row, goes back below the flap once that dialog closes, and sits at the top of the screen in theater mode. |
| `delete-agent-pill` | computer | Delete agent shows a pill saying nothing would be lost for an agent whose commits are all on another branch, and one saying its commit would be lost for an agent with a commit on no other branch, from open through 4 seconds later, without the dialog's height changing. |
| `macro-picker` | computer, phone | The macro picker's rows carry no per-row button, typing filters them, Enter runs the highlighted macro (its bytes go out on the pane's socket on a computer, its text lands in the message box on a phone), and "Edit macros…" opens the Macros dialog. |
| `phone-editor-tree` | phone | On a phone the editor shows the file tree with no file open, hides it when a file is opened, shows it again from the header's toggle, and keeps it shown after the explorer's ⋯ menu opens and closes, on a tap outside it and on Escape. The first file opened from the tree is one step the browser's Back undoes, and switching to another file adds none. |
| `phone-preferences-back` | phone | On a phone, from both "/" and "#/", the browser's Back from an edited Preferences topic returns to the topic list, and a second Back sets the dialog aside with a "Restore" toast without leaving the app. |
| `phone-preferences-values-under-help` | phone | On a phone, a Preferences row with a value has its control below its help text and the help text spans the row's width, and a switch stays beside its label. |
| `computer-dock-appears` | computer | On a computer, moving from an agent with no terminal to one whose terminal was last left folded away or alone on screen, and opening the first terminal on the agent on screen, each show the agent with its dock and no error card. |
| `one-driver` | two computers | With a second device having taken over an agent, a confirm that was open on the first device has its action disabled with a reason naming that device, and the agent menu's changing entries are disabled under a reason naming it. |
| `phone-tree-card` | phone, computer | On a phone a long press on a file in the editor's tree opens its menu as a card over the bottom of the screen that its own opening touch chooses nothing from, a tap outside it and the browser's Back close it without moving the page, a tap on an item chooses it, and while another device drives the agent the card says why its writes are greyed. |
| `standalone-new-folder` | computer | New standalone agent: the name box opens pre-filled while random names are on by default and empty while they are off, and says the folder dux creates; Use an existing folder or project… opens the picker at its own height and Back returns with the name kept; Create agent makes an agent whose folder dux created. |
| `standalone-folder-files` | computer | A standalone agent in a folder dux created shows No files yet while empty, lists a file written into the folder, and deletes it through the Discard confirmation back to the empty card. |
| `task-manager-long-names` | computer, phone | In the Task Manager, an agent with a very long name keeps every column and its Force stop button inside the dialog on a wide computer, a narrow computer and a phone, nothing scrolls sideways, the name is shortened with an ellipsis, and its full name shows in a tooltip. |
| `computer-tab-middle-click-close` | computer | On a computer, a real middle-button click on a tab of an agent with two tabs opens the Close tab confirmation, and after Cancel both tabs are still there in the same order. |
| `computer-terminal-row-tabs-grow` | computer | On a computer, a standalone terminal row grows with the strip's + from one tab to three, and the list shows one row for it that says 3 tabs while the strip shows three pills. |
| `computer-terminal-row-tab-middle-click-close` | computer | On a computer, a real middle-button click on a tab of a terminal row with several tabs opens the Close terminal confirmation, and after Cancel the tabs are still there in the same order. |
| `closing-force-stop` | computer | On a computer, a terminal tab closed from elsewhere whose shell ignores the close shows as Closing in its row's strip, picking it shows its closing card in the row's pane with no terminal screen, the pane header's menu offers Force stop… before any other terminal action and the row's Close… right after it, and no editor, its pill's menu offers Force stop… alone, the confirmation opens on Cancel, and Force-stop removes it and lands on the row's other tab. |
| `computer-strip-controls-level` | computer | On a computer, a strip whose tabs overflow keeps its + level with its tab pills when the scrollbar takes space under the tabs. |
| `computer-dock-strip-controls` | computer | On a computer, the dock strip under an agent with two terminals keeps its + and its layout controls inside the strip, the layout controls to the right of the +. |
| `computer-search-line-cut` | computer | When the sidebar is narrow, a row's search match line keeps its lit characters inside the box without overflowing, keeps words next to the match, marks every hidden side with an ellipsis, keeps the start whole for an early match, and leaves a line that fits untouched. |
| `changes-file-row-centring` | computer, phone width | In the Changes pane a changed file's name, line counters, checkbox and ⋯ sit on its row's vertical centre, and every letter of the name, descenders and underscores included, is drawn whole, at rest and pointed at, on a computer and at phone width. |
| `changes-folder-row-centring` | computer, phone width | In the Changes pane a folder row's name, figures, checkbox and ⋯ sit on its row's vertical centre with every letter drawn whole, and a figure that does not fit is hidden whole rather than half shown, at the pane's default width and a wider one, at rest and pointed at, on a computer and at phone width. |
| `changes-heading-row-centring` | computer, phone width | In the Changes pane a section heading's word, line counters and count pill sit on its row's vertical centre with the word's letters drawn whole, at rest and pointed at, on a computer and at phone width. |
| `changes-status-marker-row-centring` | computer, phone width | In the Changes pane a changed file row read through the status marker shown at rest keeps that marker, its name and its counters on the row's vertical centre with every letter drawn whole, on a computer and at phone width. |
| `changes-failed-row-centring` | computer, phone width | In the Changes pane a folder's failed row, which shows a status marker instead of a checkbox, keeps that marker, its message and its Retry button on the row's vertical centre with the message drawn whole, and an open folder that could not refresh shows its Retry and its ⋯ at one height, on a computer and at phone width. |
| `changes-row-text-whole` | computer, phone width | In the Changes pane a file name shortened with an ellipsis, and a match the filter highlights inside a name, are drawn whole with nothing cut off above or below and stay on the row's vertical centre, at rest and pointed at, on a computer and at phone width. |
| `changes-tree-rows-one-height` | computer, phone (finger) | In the Changes pane's tree a file row and a folder row are the same height, and the folder's open-and-close toggle is at least 40px, in the phone layout and at computer width, with a finger and with a mouse. |
| `computer-terminal-row-close-all` | computer | On a computer, Close… in the menu of a terminal row with three tabs asks to close all three, says how many, opens with Cancel focused, and Cancel leaves the row and its tabs. |
| `phone-terminal-row-strip` | phone | On a phone, a terminal row with two tabs shows its strip under the header, and tapping the other pill selects that tab and moves the address to it. |
| `phone-strip-plus-pinned` | phone | On a phone, a terminal row with three tabs and an agent with three tabs keep the + in view at the strip's right end without scrolling, and the last tab, scrolled into view, ends before the +; the agent strip's provider arrow is in view too. |
| `phone-select-text-aligned` | phone at three scales | At device scales 2, 3 and 2.625 the select-text overlay's items and rows sit within one device pixel of the terminal's cells, a caret asked for at a cell's middle lands in that cell's item, a selection's highlight starts and ends within one device pixel of the drawn blocks and of a wide character's two cells, lies over no cell past a row's last selected cell and nowhere over another highlight, and copying a wrapped line gives the unwrapped line. |
| `phone-select-text-mode` | phone, computer | On a phone, Select text in the pane's menu turns the select-text mode on with a notice that output is paused, output the program prints meanwhile stays off the screen until Done and then appears in order, a press in the message box leaves the mode, even one the menu that turned the mode on takes while it fades out, which also puts the cursor in the message box, the entry is in the menu of a computer with no touch too, and absent from the menu of a pane the phone only watches. |
| `computer-select-text-mode` | computer at scales 1, 1.25 and 2 | On a computer with a mouse and no touch, the pane header's menu offers Select text; with the mode on, a real mouse drag highlights exactly the drawn cells at device scales 1, 1.25 and 2, a double-click copies a word and a triple-click a whole line, a wrapped one included, with no line break after it, a drag to the start of the next row keeps the line break it covers, the copy shortcut, the browser's copy command, Ctrl+Shift+c, Ctrl+Insert and a drag out of the selection into a plain or a rich-text field give a wrapped line as one line, each copy is confirmed and the chords are kept from the browser, the header shows Copy and Done, nothing the mouse or keyboard does reaches a program that has taken the mouse while a click outside the mode does, Escape, the header's Copy and Done and the menu's Done selecting text each end the mode with the keyboard back on the terminal, and with an agent and its terminal split on screen and the message box on, Tab into the terminal or a press there ends the agent part's mode, while the agent row's menu turns the mode on in the agent's part with the header's Copy and Done shown, the keyboard out of the message box where Ctrl+Shift+c is the mode's, and one Escape ending it. |
| `computer-drag-selects-under-mouse` | computer | On a computer, over a program that has taken the mouse, a real plain drag selects and copies exactly the dragged text and sends the program nothing, a click reaches the program only on release at the pressed cell, though let go in the next cell, and clears the selection, double and triple clicks, the wheel and the middle button reach it, a drag with the middle button held reaches it whole with every move and release after its press, a drag inside a link after a right click on it opens nothing while a click on it opens it, Shift with a drag sends the program the whole drag from the press without the Shift bit, with no program tracking the mouse a drag inside a link selects and opens nothing while a click on it opens it, and in the default encoding the selection stays until the wheel reaches the program, which clears it; with ui.drag_selects_text off a plain press reaches the program at once and Shift with a drag selects. |
| `providers-dialog` | computer, phone | The Providers dialog opens from the Configuration menu, adds a custom provider that appears in the provider menu after Save, carries a rename through to an agent using it, lists that agent in the delete confirmation and moves it to the default on Save, and uses the list-then-edit steps on a phone. |
| `providers-delete-button` | computer, phone | A deletable provider has a visible Delete… button in the Providers dialog's bottom bar on a computer and on a phone, where Cancel and Save stay side by side at equal widths below it; the phone's list step and a provider dux ships do not, and it deletes after the confirmation. |
| `buttons-level-in-dialogs` | computer, phone, computer width under a finger, phone width with a mouse | In the Macros and Providers dialogs New is as tall as the search field beside it, Rename agent's bottom-bar buttons share one height, and in the pull requests dialog Sort is as tall as the view tabs beside it, on a computer, a phone, a computer-width window under a finger and a phone-width window with a mouse. |
| `buttons-level-in-strips` | computer, phone, computer width under a finger, phone width with a mouse | Each control of the editor's status strip is no taller than the strip and ends on screen, and the buttons of an agent's pane header share one height, on a computer, a phone, a computer-width window under a finger and a phone-width window with a mouse. |
| `preferences-rail-buttons` | computer, phone | In the Preferences dialog's topic list, Edit agent providers… and Open config.toml… are as tall as the topic rows and their words start as far from the left edge as the rows' words do, on a computer and on a phone. |
| `pull-request-menu-refresh` | computer, phone | The pull request menu offers Refresh pull request information, which sends the refresh, from the banner's menu on a computer and from the header chip on a phone, where that chip opens the menu even with one pull request. |
| `provider-warning-icon` | computer | A provider that is not installed shows a warning icon beside its name in the menu that chooses a new tab's provider and in a tab's Change provider submenu, an installed one shows none, and pointing at the icon opens a tooltip saying how to install it. |
| `picker-footer-buttons` | computer, phone | The New agent picker's footer actions, Add a new project… and Add standalone agent…, are outlined buttons with an icon, a gap apart, never underlined links or plain words, at least 32px tall on a computer and 40px on a phone, lie inside the footer, and each says what it does on a line under its title inside the button. |
| `dialog-standalone-actions` | computer, phone | In New standalone agent and New agent from PR, the action that leads on to the existing-project step (Use an existing folder or project…, or choose an existing project) is an outlined button with no underline, at least 32px tall on a computer and 40px on a phone. |
| `dialog-problem-jump` | computer | In the Macros and Providers dialogs, the jump to the entry with a problem (Show the macro, Show the provider) is an outlined button with no underline. |
| `new-agent-diverged-pill` | computer | In a project whose leading branch and origin's copy have each moved on and whose checkout has uncommitted changes, New agent shows a warning pill saying the agent starts from the local branch behind origin while Copy uncommitted changes is ticked, and none once it is unticked. |
| `persons-worktree-dialogs` | computer, phone at 390 wide | On a computer and at 390 wide, the worktree manager lists the person's own worktrees apart, each one to pick or saying why not, and one dux cannot place on its own; picking the person's shows the engine's caution above Create agent, and removing the one dux cannot place says so with no branch box; Delete project counts only dux's worktrees that go, names in yellow the person's worktree and dux's holding another as staying and in red whose uncommitted files go; Delete agent of an agent in the person's worktree has no box and says it stays; nothing overflows. |
| `stop-programs-dialog` | computer, phone | Deleting a worktree no agent holds while a program dux started stands in it asks to stop the program and delete the worktree, on a computer and on a phone, names the program, opens with Keep the worktree focused, and keeping leaves the worktree where it was. |
| `dialog-editor-buttons` | computer, computer width under a finger | The code editor opened as a dialog draws its status bar's Copy path, encoding, language and Open local editor buttons without an outline (no drawn border) and with no underline, and the changed-on-disk banner's two actions, in both its changed and its deleted state, as outlined buttons (a drawn border) with no underline; each is at the dialog buttons' height: 32px on a computer and 40px under a finger. |
| `editor-same-count-edit` | computer | A file open in the editor shows an edit on disk that keeps its status and its counts of added and removed lines, without the window gaining focus or a tab switch: a buffer with no unsaved edits shows the new content, and one with unsaved edits shows the changed-on-disk banner. |
| `providers-dialog-cli-fields` | computer | In the Providers dialog the CLI a command runs, whether its tabs keep their conversations and the Codex hook are saved as chosen, off and on, and shown again when the provider is opened, and the Codex hook is there while the provider runs Codex, chosen or by its command's name, and nowhere else. |
| `stopped-tab-card` | computer, phone | A stopped tab whose conversation did not open shows its sentence with Try again and Start a new conversation, each pressable, at least 32px tall on a computer and 40px on a phone, and apart from each other, on a computer and at phone width. |
| `stopped-tab-go-to-that-tab` | computer, phone, a second computer | A stopped tab whose conversation another tab has open offers Go to that tab beside Try again and Start a new conversation, apart from each other and at least 32px tall on a computer and 40px on a phone; Go to that tab shows the other tab, and while another device drives the agent, on a computer and at phone width, the two that start something are disabled, with the reason under all three, and Go to that tab is not. |
| `held-back-variables-dialog` | computer, phone | The agent menu's Held-back variables dialog lists the names dux held back from the agent's running tab as chips and shows none of their values, closes on Escape and on Close, and puts focus back on the menu button, on a computer and on a phone. |
| `computer-hint-toasts-limited` | computer | In a terminal whose program uses the mouse, clicking a link several times in one page load shows the link hint toast once and asks dux once; after a reload it shows again, once the limit is spent it never does, and Show hints again in Preferences brings it back. |
| `editor-media-player` | computer | A video opened in the editor plays in dux's own player: it opens paused on its picture with no browser controls, Play plays it and Pause holds it, a click on the scrubber jumps there, pointing at the scrubber shows the time there in a tooltip, and the bar's buttons and volume slider share one height, and Full screen puts the player itself in the browser's full-screen mode and Exit full screen leaves it with the focus back on Full screen. |

The last column is each check's own `protects` sentence, word for word:
`run.sh --list` prints those sentences, and the runner (and `--list`) refuses
to start when the table and the checks disagree, naming every difference.

## Reading a failure

A failing check prints one line that says what it expected and what it found:

```
FAIL form-discard (2.0s): with nothing changed, "Environment: polish-onboarding" should have its Save disabled; it is enabled
     screenshot: failures/form-discard.png
```

A screenshot of every page the check had open when it failed is saved in
`checks/failures/` (named `<check>.png`, or `<check>-<n>-<device>.png` when it
had more than one device). That folder is ignored by git and emptied at the start
of every run. A line of the form `FAIL <check> (…): the check itself broke: …` is
the script failing rather than the product (a stack trace follows it); a line
naming a timeout says what was being waited for and what was seen last.

The run ends with a count and exits non-zero when anything failed.

## Adding a check

- **One file per check** in `cases/`, named for the behaviour in kebab case
  (`<surface>-<behaviour>`, e.g. `phone-toasts`). The runner picks up every
  `cases/*.js`. The file exports:

  ```js
  module.exports = {
    protects: "One sentence: the behaviour, as a person sees it.",
    async run(ctx, H) {
      const dev = await H.device(ctx, "computer") // or "phone"
      await H.goto(dev, H.agentHash(await H.agentId("polish-onboarding")))
      await H.drive(dev)
      // ...act, then H.expect(condition, "expected X; found Y")
    },
  }
  ```

  Give it a row in the table above too, with its `protects` sentence copied
  exactly; the runner will not start until you do.

- **The helpers.** `harness.js` is the check vocabulary: `device` (a computer at
  1440x900 with a mouse, or a phone at 390x844 with touch and a phone's screen;
  `userAgent` makes it a different device), `goto` (a fresh load, which also
  lets in and closes the toasts the server replays to a page that opens),
  `drive` (waits until this device drives the pane on screen; the take-over
  card there fails the check), `takeOver` (for a check that means to take a
  pane from another of its devices: waits for the card and presses Take over),
  `press` and `hover` (a real mouse click or tap, or a pointer move, on an
  element named the way a screen reader names it, once it has held still; one
  that never holds still, or anything lying over it, a toast included, fails
  the check), `reasonFor` (the reason a disabled control in a dialog gives when
  pointed at, read from its own tooltip), `dismissOwnToasts` (closes toasts the
  check raised itself, and says which), `liveToasts`, `paneMenu`, `openEditor`,
  `back`, `waitForDialog`, `waitForDialogGone`, `waitForNoDialog`,
  `dialogs`/`topDialog` (every open dialog measured: name, box, buttons, title
  row, footer, fields, whether focus is inside), `focused`, `focusIsMarked`
  (whether focus is on the very element a press remembered with `mark`, not
  merely one with the same name), `waitFor` (a condition in the page), `until`
  (a condition on this side), `frames`, `expect` and `fail`.
  `dialogs.js` holds the representative dialog of each kind and how to open it.
  The browser, the REST client (`H.lib.api`, `H.lib.agents`), the container
  shell (`H.lib.containerSh`) and the seed are the screenshot scenes' own, in
  `../screens/lib.js` and `../screens/seed.js`: extend those when a check needs
  something new there, so the scenes and the checks share one driver.
- **Assert behaviour, never a class name.** Find things by role and accessible
  name, and assert what a person gets: which dialog is open, where its box sits,
  what has focus, what a field holds, what request went out, what a socket sent.
  A structural attribute the app sets on purpose (`role`, `data-slot` on the
  modal's parts) is fine to find a part by; styling classes are not, because
  they change for reasons that have nothing to do with the behaviour.
- **Fail in words a person can act on.** Every `expect` says what was expected
  and what was found ("should open with focus on its Cancel button; focus is on
  input "Agent name""). Quote names and measurements; never just "assertion
  failed".
- **Fast and deterministic.** No fixed sleeps where a condition can be waited
  for: `waitFor`/`until` with a timeout and a message. A fixed wait is allowed
  only when the time is itself the behaviour (the Delete agent pill's "4 seconds
  later", three Enters at a person's pace), or when the check waits for
  something NOT to happen (a second create that must not be sent), with a
  comment saying so. Measure after two animation frames, and read a box once it
  holds still. Keep a check to one behaviour and well under 15 seconds.
- **Independent.** A check starts from the seeded workspace, sets up what it
  needs and puts back exactly what it changed, through `ctx.after(fn)`, which
  runs after its pages close, pass or fail, and on Ctrl-C. Register the undo
  before making the change, so an interrupt between the two still runs it.
  Never leave an agent, a commit, a branch, a saved setting or a draft behind; a
  create that must not happen is held or refused with request interception,
  never let through. A second Ctrl-C or a killed runner skips the undo, so a
  check that can change something new also extends the start-of-run check
  (`workspaceProblem`) and its repair (`backToSeed`) in `run.js` in the same
  change: a branch a check makes is named `checks-…`, and a file it edits is
  copied aside first, as `new-agent-wait` does with the config file.
- **Driving.** Use `drive` before anything that types into or changes an agent.
  A check that opens a second device on a pane its first device drives says so
  with `takeOver`; the take-over card anywhere else is a failure.
- **Toasts.** The server replays every status it finished in the last 30
  seconds to each page that opens. `goto` waits for that replay to end and
  closes those toasts, since they belong to earlier checks. After that, a
  toast lying over a control a check presses fails the check, naming the toast
  and the control: covering a control is exactly the kind of bug a check is
  for. A check that raised a toast itself and has to reach past it closes it
  with `dismissOwnToasts(dev, "what it raised")`.
- **Prove it fails.** Before committing a new check, run it once against a state
  where the behaviour does not hold (a different dialog, a skipped setup step, a
  wrong expectation) and see its FAIL line read sensibly.

## Keeping it in step

**A change to a screen or behaviour a check covers updates that check in the same
change, a new dialog or recurring browser-verified behaviour gets a check, and a
check that no longer matches the product is fixed or deleted, never skipped.**

There is no skip mechanism on purpose: a check that is wrong is either made right
or removed, with the reason in the commit message. Run the whole suite after any
web UI change, and before committing one.

## Known limits

- **Headless Brave (and Chromium) keeps user activation forever.** A real
  browser drops it, and the app pushes a dialog's history entry only with one,
  so a check about history passes here in cases where a person's browser could
  behave differently. Paths that depend on having no activation cannot be
  checked here.
- **Local only.** It is not in CI yet; it needs the preview container and a
  Chromium on the host.
- **One workspace.** It shares the preview with the screenshot scenes, so do not
  run it while `reshoot.sh` is running. A run without `--reuse` also removes
  whatever that stack held, so give a stack you want to keep a compose project
  of its own.
