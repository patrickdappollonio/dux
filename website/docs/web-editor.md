---
title: The code editor
description: A real Monaco editor in the browser for any file in a worktree or a terminal's directory, with previews, path search, diffs against HEAD, file management, drag-in uploads, and open-in-local-editor.
group: Web UI
order: 62
---

Sometimes you do not want to ask the agent to fix a typo, you just want to fix it. Server
mode ships a real code editor, built on **Monaco** (the engine behind VS Code), right in
the page. Open a file, edit it, save it, and the agent working in that worktree sees your
change on disk immediately.

## Opening it

The editor opens as a full-screen overlay from a few places:

- An agent's `⋯` menu has **Open editor here**.
- A terminal's `⋯` menu has the same pair, rooted at the directory that terminal opened
  in (see below).
- A changed file's `⋯` menu has **Edit**, and clicking a changed file opens its diff.

For a separate browser tab, the agent's `⋯` menu also has **Open editor in new tab**, and the editor's header carries a matching icon that opens the current file there (middle-click works, it is a real link).

The new tab opens that file the way you were looking at it: the same file or diff view, Preview on or off, a language you picked by hand, an encoding you reopened it in, and the line your cursor was on, scrolled to the same place. Your other open files stay behind.

> [!NOTE]
> Unsaved edits stay in the tab you typed them in. The new tab opens the file as it is saved on disk. When you click the icon or middle-click it, the tab you left says so; opening it from the browser's own right-click menu shows no notice.

> [!IMPORTANT]
> The editor overlay is **desktop-only**. Monaco is a poor experience on a touch screen, so on a phone the overlay does not open. The standalone tab is the exception.
>
> On a phone, tapping a changed file or picking its **Edit** opens that file in the standalone editor in the same browser tab, and Back takes you to the Changes screen.

### The standalone tab

That tab holds only the editor, full-viewport, and its header reads **Editor for** followed by whatever it is rooted at.

- **Leaving on a computer.** There is no in-app link back to the workspace: your browser's Back button or closing the tab is the way out.
- **Leaving on a phone.** The header starts with a **‹** Back button, which takes you to the agent's Changes screen (or, for an editor rooted at a project or standalone terminal, to that terminal).
- Workspace messages and the "needs you" count in the tab title belong to the workspace tab. What the editor itself does still tells you there, so saves, renames, deletes and uploads confirm in the tab you did them in.

The standalone tab works on phones, best-effort:

- The file explorer is shown while no file is open and hides when you open one, so the file gets the width (the header's toggle reopens it at a phone-sized width), and the editor stays above the soft keyboard. Nothing about the explorer on a phone is remembered: back in the computer layout, it comes back at the width and collapsed state you left it in there.
- The header keeps the **‹** Back button, the explorer toggle, the name of what the editor is rooted at and **Save**.
- The File/Diff switch (on changed files), the preview toggle, the syntax language and, when dux is opened at a local address, **Open local editor** fold into one `⋯` menu at the end of the row.
- The status bar keeps the file's path, the unsaved-changes dot, the read-only badge where it applies, the pixel dimensions of an image or a video, the length of a video or a song, and the file's encoding.

## Editing next to a terminal

A terminal's two entries open the editor rooted at the directory that terminal started in.
A project terminal gets the repo root, a standalone terminal gets wherever it opened, home
included. It is the whole tree from there, files you can create and rename and save.

![The editor opened from a terminal, rooted at the repository, with the file tree on the left and a file open beside it.](/screens/editor-terminal-root.png#full)

The root is pinned to where the terminal **started** and stays there when you `cd`, so
your file tree, open buffers, unsaved drafts and bookmarkable address keep meaning the
same thing.

A terminal spawned by an agent lives in that agent's worktree, so its entries open the
agent's editor, with the full git surface.

A terminal-rooted editor has no **Diff** view (a plain directory has no last-committed
version to compare against) and no live changed-files updates. Everything else is the same
editor, and freshness still works off the other two signals: come back to the tab, or
click into it, and dux re-checks what is open.

> [!WARNING]
> An editor never outlives what it is rooted at. Close the terminal and its editor closes
> with it and says why. If you had unsaved text in it, dux stops and
> asks first, and keeps the words on screen so you can copy them out. There is nowhere left
> to save them to.

## The URL knows where you are

The address bar names the editor and the file you are looking at, so a hard refresh
reopens the editor on the same file and view, and a bookmark or shared link lands there
directly. It also carries Preview, a language you picked and an encoding you
reopened the file in, so those survive a refresh too. A link taken with the header's new
tab icon (right-click, Copy link) also names your line and scroll position; the editor goes
there once when the link opens. Opening the editor is one step in your browser history, and switching
files inside it updates the address in place, so one press of Back closes the editor and
returns you to whatever was behind it. On a phone, a file you open from the file tree is one
more step, so Back from it shows the tree first. Closing it that way loses nothing (see below).

## The layout

The overlay is two panes.

- **On the left:** a search box, a shortcut to create a file at the worktree root, and a file tree.
- **On the right:** the file itself, as the editor, a diff view, or a rendered preview, depending on the header toggles.

The header names what the editor is rooted at (**Editor for** the agent, or the terminal and where it lives) and carries the view toggles, **Save** and **Close**.

Drag the divider to resize the explorer pane, or collapse it with the toggle at the left end of the header. Your width (in pixels) and collapsed state are remembered in the browser, so the editor reopens the way you left it in the overlay and in its own tab alike.

Save with the **Save** button in the header. A toast confirms the write, and renaming, moving and deleting each confirm with a toast naming what happened. A new file or folder needs none, since it shows up as a row in the tree and a new file opens in a tab. All four say when something went wrong.

### The status bar

A thin status bar runs along the bottom, under both panes, and describes the open file:

- its path, with a dot when it has unsaved edits and a read-only badge where that applies. A long path is cut at the start, so the file name always shows. Click or tap the path to copy it
- the cursor position (`Ln 12, Col 5`, plus how many characters are selected when you have a selection)
- how many lines the file has
- its indentation (`Spaces: 2` or `Tabs: 4`), as Monaco detected it from the file
- its line endings, `LF` or `CRLF`, which is the style a save writes, or `Mixed` for a file that has both or a lone CR (see [File encodings](#file-encodings))
- its size on disk, as of the last time the editor read or saved it (unsaved edits do not count until you save)
- its [encoding](#file-encodings) (`UTF-8`, `Windows-1252`, `UTF-16 LE`, `UTF-8 with BOM` and so on), which opens the encoding menu
- the syntax language picker

Only what applies is shown:

- **A preview or a diff** leaves out the cursor, line count, indentation and line endings, which appear only while the text editor itself is on screen.
- **A binary file** shows its path and size.
- **An image** shows its path and pixel dimensions.
- **A video or a song** shows its path and length, and a video its pixel dimensions too.
- **On a phone** the bar keeps just the path, the unsaved dot, the read-only badge, the pixel dimensions of an image or a video, the length of a video or a song, and the encoding.

### Syntax language

The status bar shows the file's syntax language as a dropdown. dux guesses from the file name, and when the guess is wrong (a `Cargo.lock` that is really TOML, a config file with no extension) you can pick the right one from the full list. Start typing to search it by name or by file extension: `yml` finds YAML, `ts` finds TypeScript.

- The choice applies to the open file, including its diff view, and follows a rename or move.
- It lasts until you close the file.
- **Auto** stays at the top of the list whatever you type, and hands the decision back to automatic detection.

## Tabs

Open more than one file and the editor grows a tab strip.

Single-clicking a file in the tree opens it in a **preview tab**, shown in italic. A
preview tab is reusable: click another file and it replaces the same tab, so browsing the
tree does not leave a trail behind you. Editing the file, double-clicking it in the tree,
or double-clicking its tab promotes it to a permanent tab, and a new preview tab is free to
take over.

You can have as many permanent tabs as you like, each with its own edit history, scroll
position and cursor location. Close a tab with its `×` control or a middle-click; if it has
unsaved changes, dux asks before discarding them.

## Finding a file

The file tree loads one directory at a time as you expand it, so it has no cap on repo size. Directories list before files, alphabetically within each level. The ancestors of the file you have open expand automatically. Changed files carry the same status icon as the [Changes pane](/docs/web-git).

> [!NOTE]
> The tree is a plain filesystem listing, not a git-aware one. Gitignored files are
> included, and so is `.git/` itself, browsable like any other folder. Anything inside
> `.git/` opens read-only.

The tree keeps up with files you did not create yourself, which is most of them when an agent is working in the worktree. It picks them up:

- whenever the changed-file list moves
- whenever you come back to the window or to dux's browser tab
- whenever you switch editor tabs

**Search files…** is refreshed on the same occasions, so a file the tree has just shown you can usually be found by name too, within the limits below. For anything else, and for a file git never mentions, **Refresh files** in the explorer's `⋯` menu fetches the listing again on the spot.

Each row carries a monochrome file-type icon on the left, so it never competes with the
git-status marker on the right: folders differ open, closed and empty, and files get an
icon for their kind (code, image, video, audio, config, Markdown, lockfile, binary, and a
generic fallback).

The **Search files…** box does a fast, case-insensitive match on file **paths**, not contents.

- It is capped at 50,000 files by default, configurable via `[server] search_index_max_files`. A new value applies when the config is reloaded.
- `0` disables the cap.
- The tree itself has no such cap, so past it the tree can show a file that search cannot find.
- It leaves out `.git/objects` and `.git/logs`, and an editor opened from a terminal also skips hidden folders. The tree still lists them.

## Editing and saving

Any file inside the worktree is editable. Open it, type, and the dirty dot appears; save
writes it to disk.

dux keeps you inside the worktree: files outside it, inside `.git`, or binary blobs come
back read-only or not at all, with a badge explaining why. Text in an encoding other than
UTF-8 opens and saves in that encoding; see [File encodings](#file-encodings).

Unsaved edits survive the editor closing. Close it with the button, Escape, or the
browser's Back, and reopening brings every tab back, dirty dot and typed text included. Only
closing a dirty **tab** discards them, and it asks first.

> [!WARNING]
> Drafts live in the page, so a hard refresh or closing the browser tab loses them. The
> browser asks before leaving while any draft is unsaved, even if the editor is closed at
> the time. Save it or discard its tab and the prompt stops. The one silent exception: when
> dux itself restarts the page reloads without asking, and in-page drafts do not survive.

The size limits:

- A file over **5 MiB** does not open in the editor at all; you get an error naming the
  file's size and the limit.
- A save is refused when the file it would write is past **10 MiB** on disk, in the file's
  own encoding. The refusal names the limit and **your text
  is kept**: the tab stays dirty with everything you typed, so you can trim it down and
  save again, or copy it out.

## File encodings

### How dux picks one

dux does not guess a file's encoding. It goes by what the file itself says, and otherwise by one fixed rule:

- A file that starts with a byte-order mark opens in the encoding the mark names: UTF-8, UTF-16 LE or UTF-16 BE. The mark is kept, and written back when you save.
- A file that is valid UTF-8 opens as UTF-8.
- Anything else opens as Windows-1252 (the superset of ISO-8859-1, or Latin-1). Every byte has a character there, so nothing is lost.

Binary means real binary content, like a picture: a file with NUL bytes or a known binary signature. It is the one thing that does not open as text in any encoding.

When a file lands in that last case, an amber notice above the text says it isn't valid UTF-8 and opened as Windows-1252. Windows-1252 is only the fallback: a file that is really Shift_JIS or Windows-1251 will look wrong. Dismiss the notice with its `×`, and it stays away for that file until you reload the page.

### Reopening and converting

The status bar always names the open file's encoding, on a phone too. Click it for two menus.

**Reopen with encoding** reads the file again in the encoding you pick: UTF-8, UTF-16, the Windows and ISO-8859 code pages, Mac Roman, KOI8, Shift_JIS, EUC-JP, GBK, GB18030, Big5, EUC-KR and more.

- Any file can be reopened in any of them, plain UTF-8 included. If the text comes out garbled, reopen it in the right one.
- If the bytes are not valid in the encoding you picked, the file stays open as it was and a toast says why. You never get replacement characters that a save would write back over the real bytes.
- With unsaved edits, dux asks first, because reopening replaces them.
- The diff view of the file follows the encoding you picked.

**Save with encoding** saves the file right now in the encoding you pick, which is how you convert it, most usefully to UTF-8.

- UTF-16 is always saved with a byte-order mark, so it is recognised the next time it opens.
- A file that is read-only for any reason other than its encoding has no save, so it has no such menu either.
- The encoding the file is already in is shown as current there, not offered: saving in it is just **Save**.

If you reopened a file in a code page and it is later rewritten as UTF-8 (by an agent, say), an amber notice says it is open in the encoding you chose but now looks like valid UTF-8, so you can pick UTF-8 from the status bar before you save. A chosen encoding stays with the file when you rename or move it, and ends when you close it.

### One operation at a time

One thing happens to a file at a time. While a save, a conversion, a reopen or a reload of it is under way:

- The others wait: their menu rows and buttons are unavailable until it finishes.
- The text cannot be typed into while a reopen or **Reload from disk** is reading the file, since what it reads replaces the text.
- If the server has not answered after a minute, the editor stops waiting, says so, and frees the file. A save that timed out may or may not have been written, so reload the file to see what it holds.

The editor only opens regular files: a named pipe, socket or device at a file's path is refused.

### When a file opens read-only

A save writes back exactly the bytes it read for everything you did not touch, with one exception, line endings, below. Where an encoding cannot keep that promise, the file opens read-only in it and an amber notice says why, so a save never changes bytes you did not edit. That happens when:

- the encoding spells some of the file's characters two ways and would write them back the other way, or has no way back for them at all (some Shift_JIS, Big5, GBK and GB18030 files, and ISO-2022-JP files with half-width katakana, are like this), or
- the file starts with two byte-order marks, or (in an encoding with no mark of its own, like GB18030) with the byte-order mark character, because the editor drops it.

It is still text. Reopen it in another encoding from the status bar to edit it, or convert it with **Save with encoding** (any encoding except the one that cannot write it back). A file whose text starts with the byte-order mark character cannot be converted to UTF-8 or UTF-16 either (see below); edit it outside dux instead.

### Line endings

The editor keeps one line ending style per file, the one the status bar names, and a save writes every line ending in it, whatever you typed or pasted.

- A file whose line endings are mixed, or that has a lone carriage return (as old Mac files do), gets an amber notice saying that saving writes every line ending as the style named there, and the status bar says `Mixed`. Nothing changes until you save.
- When the file is rewritten with the other style and reloads, the style changes with it. Undoing past that reload brings back your earlier text but not the earlier style: the status bar always names what a save writes.

### The byte-order mark

The byte-order mark is a property of the file, chosen with **Save with encoding**, never a character in the text. A save in UTF-8 or UTF-16 is refused when the text itself starts with the character U+FEFF, because those encodings would write it as a mark and the file would read back without it. Nothing is written; delete that character and save again.

> [!IMPORTANT]
> A save is refused when the text holds a character the file's encoding cannot represent. That includes one it would only write as a look-alike that reads back differently.
>
> - An emoji or a Chinese character typed into a Windows-1252 file is refused.
> - Shift_JIS writes `¥` as a backslash, so that is refused too.
>
> Nothing is written and your text stays in the tab. The toast names the first such character and its line and column as the editor shows them. Remove it, or use **Save with encoding** to convert the file to UTF-8.

## When the agent edits a file you have open

**If you have not touched the file**, it refreshes in place, with no banner and nothing to
click, and your scroll position and undo history come along.

**If you have unsaved edits**, a notice appears across the top of the pane saying the file
changed on disk, offering **Reload from disk** (which confirms first, because it discards
everything you typed) and **Keep mine**. If the file was deleted rather than changed, the
notice says so and offers to close the tab or keep your copy open.

**Your save cannot clobber the agent's work.** dux refuses a save that would overwrite a
file changed since you opened it, and gives you three choices: overwrite anyway, reload the
disk version, or cancel. Cancelling keeps your text exactly as typed.

> [!NOTE]
> dux does not watch the filesystem. It notices that the file changed on disk when git
> reports it changed in the agent's list of changed files, even by an edit that keeps its
> line counts, when you come back to the browser window, and when you switch to the tab. A
> change goes unnoticed while you sit on the file's tab with the window already focused when
> the file is:
>
> - ignored by git,
> - open in an editor that starts in a terminal's folder, which has no list of changed files, or
> - inside a folded folder of new files, which the Changes pane shows as one row, when the
>   agent's new files run into the thousands (a dependency folder, say): then only a file
>   added to it or removed from it changes that row.
>
> Looking away and back resolves each.

> [!IMPORTANT]
> While another device is driving the agent (or the terminal the editor is rooted at),
> the editor is read-only: a line at its top says why (it says the same while this device is not driving it, with its take-over card up, and while it connects or reconnects), saving, creating, renaming, moving,
> deleting and uploading are greyed out, and what you typed stays in the tab, unsaved. Take
> the agent over and save again. A change that is sent anyway is refused by dux with a
> message naming the device that is driving. Opening and reading files always works.
>
> A change is judged by where the file is as well as by which editor made it. An editor
> rooted at a terminal can reach folders that belong to agents (a standalone terminal's
> starts at your home folder), and saving, creating, renaming, moving or deleting inside
> the folder of an agent another device is driving is refused there too, naming that agent
> and the device. Deleting or moving a folder that contains such an agent's folder is
> refused the same way.
>
> An editor in its own browser tab edits as the tab it was opened from. Opened from the
> device that is driving, with **Open editor in new tab** or the **Editor** button in the Changes pane's header (an icon alone on a phone),
> it can save; when another device takes the agent over it turns read-only, and it can
> save again once the tab it came from takes the agent back. Opened from a bookmark or a
> pasted link, or wherever the browser gives the new tab no link back to the tab it came
> from, it has no tab behind it: it can save while nobody is driving and is read-only
> while any device is. While nobody is driving, every editor tab can save.

## Creating, renaming, moving, and deleting files

Right-click anywhere in the file tree:

- **New File…** and **New Folder…** are always on the menu. A brand-new file opens immediately. Where the new entry lands depends on where you right-click:
  - on a file row, in that file's folder
  - on a folder row, inside it
  - on the empty area below the tree, at the worktree root
- **Upload here…** takes a file off the computer you are sitting at and puts it in the folder you right-clicked, resolved exactly as New File would. It pastes nothing into any terminal (see [Dropping and pasting files](/docs/dropping-files)) and is absent when the server has uploads switched off.
- **Rename…** works on files and folders alike. If the file has unsaved changes, dux blocks the rename until you save or discard them.
- **Move…** puts the entry in a different folder, name unchanged. You get a folder browser opening on the folder the entry is already in, and the line above it always spells out exactly where the thing will land. Same unsaved-changes rule as Rename, and the same tab bookkeeping.
- **Delete…** is permanent.
- **File info…** (**Folder info…** on a folder) is read-only. See below.

### File info

The panel shows:

- the full path
- whether it is a file, a folder or a symlink (and for a symlink, what it points at)
- size in human units and exact bytes
- last modified, in your own timezone
- the permission bits, both as `rw-r--r--` and as `644`
- what git makes of it: unmodified, the exact change and which side it is on, ignored, inside a different repository (a nested clone or a submodule), or no repository at all

dux asks git itself for that line. Ignored and nested are named because `git status` says nothing about either.

The panel reads the file when it opens and again whenever you come back to the browser tab, and that is all: there is no polling. Delete the file elsewhere and switch back and the panel closes itself. If it vanishes while you sit on the focused tab, the panel will not know until the tab regains focus.

> [!CAUTION]
> **There is no trash on the server.** Confirming a delete removes the file, or the folder
> and everything inside it, straight from disk, and an open tab on it closes.
>
> For the same reason, a **Move…** onto a name that is already taken is **refused
> outright**, not offered as an "are you sure?". Rename one of the two first, then move.

### When a folder is busy

Deleting, renaming or moving a folder is refused while something lives in it. The refusal names which:

- an agent's worktree or a standalone agent's folder
- a dux project's repository
- an operation dux is running there
- something dux started that is still running there
- a terminal whose shell is standing in it

While the delete or move runs, nothing new can start inside that folder.

A symbolic link is judged at its own path as written. Deleting or renaming one leaves what it points at alone (so a link that only points into a folder another device is driving can still be removed), while a link that is itself, or sits inside, a driven folder, an agent's folder, or a project's repository is refused.

dux's `.dux-agent-folder` mark file inside any folder dux created for a standalone agent cannot be deleted, renamed, moved, overwritten, or replaced through the editor, whichever root the editor was opened at (including a standalone terminal rooted at home, a project terminal, or another agent whose folder contains it).

Renaming, moving, or deleting a file that has other open editor tabs pointed at it (or, for
a folder, tabs pointed anywhere underneath it) keeps everything in sync: a rename or move
retargets those tabs, and a delete closes them.

## Dragging files in from your desktop

Drag files from your own machine onto the file tree and let go, and they are saved into the worktree on the server. This is how you get a logo, a fixture, a CSV or a screenshot into the project from a laptop that is not the machine dux runs on.

Where they land is where you point:

- **A folder row** takes the files into that folder.
- **A file row** takes them into the folder that file is in, the same rule New File… follows.
- **The empty space** below the tree takes them to the worktree root.

The receiving row is highlighted while you are still holding the files, and a toast afterwards names the folder. The tree and the file search pick the files up as soon as they land.

### What you get

These are **ordinary files**: `git status` shows them, they appear in the agent's Changes pane straight away, and you can commit them. That is the difference between this and dropping a file onto an agent's pane, which is scratch that dies with the agent. See [Dropping and pasting files](/docs/dropping-files).

A drop here pastes nothing into any terminal and needs no input ownership: it saves files and stops.

- **Nothing on disk is overwritten.** If a name is taken the file is saved under a new one, with a timestamp and a counter, and the toast tells you what it is called now. If the name belongs to a symbolic link, the drop is refused instead: remove the link or rename the file. (**Move…** instead refuses an occupied destination outright, because a move names one exact destination while a drop names only a folder. Neither overwrites.)
- **Your filenames are kept exactly as you had them**, accents and all. A name dux cannot use is refused with the reason rather than rewritten.

### What is refused

- **Outside the worktree, or into `.git`**, exactly as creating, renaming or moving into either is.
- **Folders.** Dropping a folder is refused by name, with the files dropped alongside it still saved, and one toast says which was which.
- **Folders reached through a symlink** (see below).

A drop that misses the tree entirely, landing on the editor or the tab strip, does nothing at all, so the browser never navigates the tab away and takes everything unsaved with it.

> [!IMPORTANT]
> A drop is **stricter than New File…, Rename… and Move… in one way**: those three follow a symlinked directory that stays inside the worktree, so `New File…` inside a `libs -> packages/libs` link works, while a drop refuses any folder reached through a link and says so. To drop into a linked folder, navigate to the real one.

### Switching it off

The whole feature is off when `[server] file_drop_max_bytes` is `0` (the tree does not react to a drag), and the same size limit applies here as anywhere else. This setting is read at startup, so changing it needs a server restart.

## Syntax highlighting and language niceties

Around eighty languages get syntax highlighting: Rust, Go, Python, JavaScript and TypeScript, C and C++, Java, shell, SQL, YAML, HCL, Dockerfile, Markdown and many more, including bare-filename matches like `Makefile` and `Dockerfile`. Two file types get extra help:

- **JSON** gets dedicated highlighting.
- **TOML** gets dedicated highlighting, which is what you want when editing a `config.toml`. This is the same editor behind the app menu's **Edit config file…** entry.

The editor highlights only: there is no validation, IntelliSense or cross-file diagnostics.

## Markdown and SVG preview

For Markdown files (`.md`, `.markdown`, and friends) a **Preview / Edit** toggle renders the current buffer, unsaved edits included.

- It handles GitHub-flavored Markdown and rewrites relative image paths so they load from the worktree.
- A leading YAML frontmatter block is rendered the way GitHub renders it, as a key/value table above the page, with lists joined inline and a nested key shown as `parent.child`.
- Nothing you wrote is dropped: a value dux cannot read is shown as your raw text, and so is a whole block it cannot make a table of.

SVG files get the same treatment: they open as text and the toggle renders the drawing from
whatever is in the buffer right now.

The toggle is there in the **Diff** view too, so a changed README can be read as a rendered
page without flipping to File first. It always shows the file's end state: your unsaved
draft when you have one, otherwise the file on disk. Toggling it off puts you back on the
diff.

## Images

Image files (PNG, JPEG, GIF, WebP, and the rest) skip the editor and open as the picture
itself, centered on the right, with the path and pixel dimensions in the status bar. There is
nothing to save, no preview toggle and no diff view: clicking a changed image in the Changes
pane shows the picture as it is on disk right now.

A picture opens fitted to the pane. The zoom buttons in its corner switch to **Fit width**
(full width, scroll down to read a tall screenshot), **100%** (actual pixels), or step the zoom
in and out. Ctrl+scroll (Cmd+scroll on a Mac) and a pinch zoom around the spot you point
at, dragging pans a picture bigger than the pane, and a double-click or double-tap goes
from Fit to 100% at that spot, and from any other zoom back to Fit. SVG previews zoom the same way, and every file opens
fitted again.

## Video and audio

Video files (MP4, M4V, WebM, MOV and OGV) and audio files (MP3, WAV, OGG, OGA, M4A, AAC,
FLAC, Opus and WebA) skip the editor too and open in dux's own player, in any editor: an
agent's worktree, a terminal's folder, on a computer or a phone. As with images there is nothing
to save, no preview toggle and no diff view, and clicking a changed video in the Changes pane
plays the file as it is on disk right now. The status bar shows the path, the length, and for
a video its size in pixels.

![The player on a video in the editor, paused part-way through: the picture, the control bar under it, and the length and picture size in the status bar.](/screens/editor-media-player.png)

A video is fitted to the pane without stretching; a song shows its name instead of a picture.
Nothing plays until you press **Play**, and it stops when you open another file or close
the editor. Under the picture sits the control bar:

- **Play** and **Pause**, which turns into a replay button once the file reaches its end (the last frame stays on screen).
- A seek bar that shows how much has played and how much has loaded. Click or drag anywhere on it to jump; pointing at it shows the time at that spot.
- The current time and the length.
- **Mute**, and a volume slider beside it. An iPhone or an iPad does not let a page set the volume, so there you get **Mute** alone and use the device's own volume buttons.
- **Playback speed**, a menu from half speed to double.
- **Full screen**, for a video: the picture fills the screen, fitted without stretching, with
  the same bar under it. The bar fades while the video plays and you leave the mouse alone,
  and comes back as soon as you move it, touch the screen or press a key; it stays put while
  the video is paused. A control you click in full screen, and a speed you pick, hand the
  keyboard back to the player, so the keyboard still plays and pauses. Press **Exit full screen**, or leave the
  way your browser always lets you, and the editor is just as you left it.

![The player on a song: the file's name where a picture would be, part-way through, with the length in the status bar.](/screens/editor-media-player-audio.png)

While the player has the keyboard focus, the keyboard plays, pauses, skips and, where
there is a volume slider, sets the volume the way a browser's own player does. Those keys stay with the player: they do not
also scroll the page or reach the editor around it, and every other key does. In full screen
no key reaches dux behind the video.

A song, and a video whose picture does not show, have no **Full screen**. Neither does an
iPhone, whose browsers can show only their own video player full screen, nor a page that
is not allowed to go full screen (dux opened inside a frame that forbids it); there the
button is simply not there. Current browsers on a computer, an iPad or an Android phone
offer it.

A long video plays without waiting for the whole file, and you can jump anywhere in it at
once; there is no size limit. Which formats actually play depends on your browser:

- A file whose format it cannot decode, or a damaged one, shows a short explanation instead
  of the player, with **Download** to save it and open it elsewhere, and **Retry**.
- A video whose sound plays but whose picture does not (an HEVC recording in a browser with
  no HEVC decoder, for one) keeps the song's layout and plays the sound, with a line saying
  there is no picture and **Download** under it. A video file that holds only sound looks
  the same: most browsers do not say which of the two a file is, so dux treats them alike.
- When the file changes on disk while it is open, is moved or deleted, stops loading
  part-way, or dux stops answering (the connection dropped, or the browser's sign-in ended),
  the player says which of these happened rather than blaming the format, and **Retry** loads
  the file again.
- A video or song whose path leads outside the folder, including through a link that points
  outside it, or into `.git` does not play: the player gives dux's reason and offers no
  **Retry**. A link to a file inside the folder plays like the file itself.
- When dux refuses the file for another reason (it is not a regular file, its name is not
  valid UTF-8 or too long, or something failed inside dux), the player gives dux's reason;
  it offers **Retry** only when another try could help, as when what sits at that path on
  disk can change.
- An empty file has nothing to play: the player says it is empty, and **Retry** loads it again
  once something has written to it.
- When the request for the file is turned away with no reason given, as a proxy between your
  browser and dux can do, the player says so and offers **Retry**.

## Diffs against HEAD

This one is for agent worktrees; a terminal-rooted editor has no Diff button.

![A file's diff against its last committed version, added lines in green and a replaced line in red.](/screens/editor-diff-head.png)

Flip to the **Diff** view (or click a changed file in the Changes pane) to see a read-only, syntax-highlighted comparison of the file's working copy against its last committed version, shown inline.

- Added files render as all-insert, deleted files as all-delete.
- If the file changes on disk while you are looking, an amber **Reload** button appears so you refresh on your own terms.

The File/Diff switch only appears on a file that has changes, so an unchanged file never
offers an empty diff. A file you are already looking at in Diff keeps the switch even if its
changes disappear (say, you revert them), until you flip back to File.

**Encodings in a diff.**

- Both sides of the diff are read by the same [encoding](#file-encodings) rules as the editor, so a change to a Windows-1252 file is a readable diff.
- A file too large for the editor to open is shown as the start of git's own patch, read by the same rule: UTF-8 when it is, Windows-1252 otherwise. That start is cut at 4,000 lines or about 2 MiB of patch text, whichever comes first (see [Git without leaving the browser](/docs/web-git#opening-a-diff)).
- The status bar names that encoding there too, and **Reopen with encoding** rereads the patch in the one you pick. If the patch is not valid in it, the diff stays as it was and a toast says why.
- Only real binary content, which includes UTF-16 for git, is shown as a binary file.

## Open in your local editor

The **Open local editor ▾** dropdown at the right end of the status bar, beside the syntax
language, launches **Cursor, VS Code, Zed, VSCodium, or Sublime Text** on the file. On a
phone it is in the header's `⋯` menu instead.

> [!IMPORTANT]
> It spawns that editor **on the server** (the machine dux runs on), so it only makes sense
> when you are sitting at that machine. dux shows it only for local-access URLs (loopback,
> `0.0.0.0`, or a private LAN address); when you reached dux over a remote URL it is not
> there at all. At a private LAN address the editor opens on the machine running dux, which may not be yours.
