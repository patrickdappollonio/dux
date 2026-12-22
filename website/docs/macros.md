---
title: Managing macros
description: Define reusable text snippets in config and send them to an agent or terminal with a quick keystroke.
group: Guides
order: 20
---

Macros are named text snippets stored in your config. Trigger one and dux types it into
the focused agent or terminal for you. Use them for prompts you repeat, long build
commands you never want to mistype, or anything you keep copy-pasting.

One `[macros]` list drives both the terminal UI and the web UI. Edits made in either
place, or by hand in the file, land in the same block.

## Defining macros

Macros live under `[macros]` in `config.toml`. Each entry is a quoted name mapped to an
inline table with two fields:

| Field     | Type   | Required | Description |
|-----------|--------|----------|-------------|
| `text`    | string | yes      | The text sent when you trigger this macro. |
| `surface` | string | yes      | Which pane the macro appears in: `"agent"`, `"terminal"`, or `"both"`. |

```toml
[macros]
"Review" = { text = "review this code for bugs", surface = "agent" }
"Build"  = { text = "cargo build --release",     surface = "terminal" }
"Lint"   = { text = "cargo clippy",              surface = "both" }
```

Names are arbitrary strings: use whatever is scannable in the picker list. Declaration
order in the file is preserved in the UI.

> [!NOTE]
> A macro can also be written as its own `[macros.<name>]` section. TOML reads those after
> every inline `name = { ... }` entry, so a section macro never comes before an inline one.
>
> dux never changes how a macro is written, so when you reorder macros, inline macros and
> section macros each take the new order among themselves. Keep all macros in one form to
> choose any order.

### Surface values

- `"agent"`: shown only when the agent pane is focused. For prompts you send to the AI.
- `"terminal"`: shown only when the terminal pane is focused. For shell commands you
  would rather not retype.
- `"both"`: shown on either pane.

Macros that do not match the current surface are filtered out, so the picker stays
short.

### Multi-line text

Write multi-line text with `\n` in a quoted string, or with a TOML multi-line basic
string:

```toml
[macros]
"Checklist" = { text = "check for:\n- logic errors\n- missing error handling\n- test coverage", surface = "agent" }
```

> [!NOTE]
> Every newline arrives as a soft line break, not a submit, so the whole macro lands as
> one composed prompt. You press Enter yourself to send it. There is no variable or
> placeholder expansion: what you write is exactly what gets sent.

## Sending a macro in the terminal UI

The macro bar opens with the `open_macro_bar` binding in `[keys]`; the in-app help
overlay shows the key it is currently bound to. It works whenever the agent or terminal
pane has your keys, windowed or fullscreen, so you can fire a macro mid-typing. With no
macros defined for the current surface, dux says so in the status line and does nothing.
If the pane has no running agent or terminal, it tells you to launch the tab first, and
the bar does not open while you are scrolled back in the pane's history.

The bar opens at the bottom of the pane, over the agent it will type into, listing only
the macros that pane can take:

![The terminal UI macro bar open over an agent pane, with a search field above a list of macro names and the text each one sends.](/screens/tui-macro-bar.png)

Once the bar is open:

- **Type** to filter by name or text content. Name matches rank first.
- **Up / Down** to move through the list.
- **Tab** to expand the highlighted name into the search field.
- **Enter** to send the highlighted macro and close the bar.
- **Esc** to dismiss without sending.

dux confirms with `Sent macro "<name>".` in the status line.

> [!IMPORTANT]
> A macro is a write like any other, so it goes through input ownership. While dux is
> [serving in the background](/docs/server-mode#serve-in-the-background-and-keep-the-tui),
> a terminal with a take-over card over it is not yours to type into: either another device
> is driving it, or nothing is driving it yet.
>
> - The bar still opens there, but Enter sends nothing.
> - The status line names the device that is driving, or says that nothing is driving yet,
>   and tells you to press **Take over** on the card first.
> - Nothing half-sends, and the macro never takes the terminal over for you.

## Sending a macro in the web UI

Every terminal pane, agent or companion terminal, has a **Macros…** button in the pane's
header on a computer (in a narrow window it moves into the pane's `⋯` menu), and a macro icon in the action flap hanging off the top bar on a phone. A macro
always goes to the pane the button belongs to, even when other terminals are open on the
page.

1. Click **Macros…** for a picker of the macros matching that pane's surface.
2. Type to filter.
3. Click a macro or press Enter to send it.

To change a macro instead of sending it, click **Edit macros…** at the bottom of the picker:
it opens the editor on the whole list, which is also where new macros come from.

The text appears at the prompt; there is no confirmation toast. If the pane's message
box is your typing surface, the macro lands in the box instead, ready for you to edit and
send.

![The macro picker open in the browser above an agent's terminal, listing the macros for that pane, a search field, and an Edit macros link at the bottom.](/screens/macro-popover.png)

If a pane has no macros for its surface, the popover says so and points you at the
editor. With no macros at all, it links straight to **Edit macros…**.

> [!IMPORTANT]
> The ownership rule applies here too: a macro never takes a terminal over for you. The
> **Macros…** button tells you why it cannot send:
>
> - **A take-over card covers the terminal** (another device is driving it, or nothing is
>   driving it yet): the button is greyed out and its hint reads "Take over to send macros".
>   Press **Take over** on the card and it works again straight away.
> - **The tab is not running:** the button is greyed out, with the hint "Start the tab to
>   send macros".
> - **The terminal is reconnecting:** if you pick a macro anyway, nothing is sent and a
>   message says so. Pick it again once the terminal is back.

## Managing macros in the terminal UI

Run `edit-macros` from the command palette to open the macros editor overlay. The action
has no default key binding, so the palette is where you start it.

Inside the list:

- The list opens in declaration order. After you add or edit a macro it re-sorts
  alphabetically for the rest of the session. The order in `config.toml` is unchanged,
  except that renaming a macro moves its entry to the end.
- It is an ordinary picker: movement keys walk it, confirming on an entry opens it for
  editing, and the close-overlay key closes it. Every key resolves through `[keys]`, so
  rebinding one moves the footer hint with it.
- `new_macro` creates a macro, `delete_macro` stages a deletion and asks you to confirm.
- Rows are clickable: one click highlights, a double click opens.

The macro form is one modal. The name field, the text field, the Agent / Terminal / Both
selector, and the Cancel and Save buttons are all on screen at once, and each is a focus
stop. Everything is clickable.

- **Movement keys** (`toggle_selection` in `[keys]`) move focus and never change a value;
  Space acts on whatever has focus.
- **The name field** takes typing immediately.
- **The text field** is multiline, so it has an explicit edit mode. Enter it deliberately
  (`confirm` while it has focus, `engage_commit_input`, or a double click) and leave it with
  `exit_commit_input`, which keeps your text. Typing on the field before you engage it does
  nothing, and it draws no caret.
- **Cancelling** writes nothing.

> [!NOTE]
> `clear_text_field` empties the text field only while the text field is the
> focused control. From any other focus stop it does nothing, so it cannot wipe the body
> while you are on the name field or a button.

Saving requires a name and some text, and refuses a name another macro already uses. dux
says which in the status line and keeps the form open.

If the macro list changed somewhere else after the editor opened (a browser, or the command
line), saving is refused and nothing is written. Your text stays in the form: copy what you
need, then close the editor and open it again to see the change.

Additions, edits, and deletions are written to `config.toml` immediately, and your
hand-edits survive: dux preserves your formatting and ordering.

## Managing macros in the web UI

Open the cog menu and pick **Configuration → Edit macros…**, or click **Edit macros…** at the
bottom of any pane's macro picker.

On a computer, the list sits on the left and the selected macro's editor on the right. On a
phone, the list comes first: tap a macro to open its editor, and the back arrow, or your
phone's own Back, takes you to the list again.

![The Macros dialog with a macro open for editing: the list on the left, the macro's fields on the right and Delete… at the left of the bottom bar, apart from Cancel and Save.](/screens/macros-dialog.png)

- **Search** filters by name and text. **All**, **Agent** and **Terminal** narrow the list to
  the macros that pane would offer, with a count on each.
- **New** adds a macro. Give it a name, choose where it is **Shown on** (`Agent`, `Terminal`
  or `Both`; the editor says what each one means), and write its text.
- **The `⋯` on a macro's row** duplicates the macro, moves it to the top, or deletes it.
  Delete asks first.
- **Delete…** in the bottom bar, set apart from Cancel and Save, removes the selected macro,
  asking the same question. On a phone it is there once a macro is open for editing, not on
  the list step.
- **Drag a row** to reorder the list. On a touch screen, press and hold the row first.

Nothing is written while you work. A dot marks every macro you changed, the dialog counts
your unsaved changes, and **Save** writes them all in one go. If something stops the save,
such as a missing name or two macros with the same name, the dialog says what and offers
to take you to the macro concerned.

> [!TIP]
> Closing with unsaved changes is safe. **Cancel**, Escape, a press outside the dialog and,
> on a phone, its close button ask before they throw anything away. Your browser's Back (from the list, on a phone) closes the
> dialog without asking and keeps your changes instead: a message offers to **Restore**
> them, and the next time you open the editor, whichever way you open it, they are still
> there. They are only gone once you discard them.

If the list changed somewhere else after you started (another browser, or the command
line), Save is refused and nothing is written, so the other change is not lost. The dialog
keeps your edits and offers to reload the list, which drops them, or to keep editing so
you can copy what you need first.

## Managing macros from the command line

```bash
dux macros ls                                   # name, surface and the first line of text
dux macros show review                          # one macro, its whole text included
dux macros add review "Review this diff" --surface both
dux macros rm review
```

- **`add`** saves a new macro, or replaces the one with that name where it stands in the
  list. `--surface` takes `agent` (the default), `terminal` or `both`.
- **`add` and `rm`** both ask before they go ahead, and need `--yes` when there is no
  terminal to ask on.
- **With dux running**, the change goes through it and applies at once. **With dux stopped**,
  it is written straight into `config.toml`, comments kept, and applies the next time dux
  starts.
- **`--remote <name>`** lists and changes a remote dux's macros instead.

> [!NOTE]
> A macro whose name is anything other than letters, digits, `_` and `-` keeps its text
> hidden on the command line, the same rule `dux config get` follows. `ls` lists it under a
> placeholder name, and `show` finds it by its real name but prints only that placeholder and
> its surface. The browser's macro editor shows it in full.

## Adding macros directly in config

You can manage macros entirely by hand. Open `config.toml` (`dux config path` locates
it), add entries under `[macros]`, and save. The changes take effect the next time dux
reads its config; new sessions need no restart.

- **Linux:** `$XDG_CONFIG_HOME/dux/config.toml`, or `~/.config/dux/config.toml` when
  `XDG_CONFIG_HOME` is not set
- **macOS:** `~/.dux/config.toml`

If you set `DUX_HOME`, the file is in that folder instead.
