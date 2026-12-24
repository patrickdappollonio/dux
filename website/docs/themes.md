---
title: Managing themes
description: Switch the built-in themes, preview them live, or write your own from scratch.
group: Guides
order: 40
---

dux comes with a long list of built-in themes, and you can write your own.

> [!IMPORTANT]
> Themes apply to the terminal UI only. The web UI has one dark palette: it ignores your
> `theme` setting and your system's light or dark preference, and a theme you write does
> not change it.

## Changing the theme

Open the **theme picker** from the terminal UI's command palette and arrow through the
options; the screen behind it previews each one as you go. It lists every built-in theme
and every theme you wrote, and labels where each one came from.

![The terminal UI theme picker open over the workspace, listing dux_dark as the current theme with the bundled themes below it.](/screens/tui-theme-picker.png)

To set it by hand instead, edit the `[ui]` section of `config.toml` and reload the config
(or restart):

```toml
[ui]
theme = "dux_dark"   # the default
```

With a dux running, `dux config set ui.theme "nord"` does the edit and the reload in one
step. `dux themes ls` lists every theme dux can load and which one is in use.

Built-in names use underscores:

```toml
theme = "catppuccin_mocha"
theme = "nord"
theme = "dracula"
theme = "tokyo_night"
theme = "gruvbox_dark"
```

The full set also has Catppuccin's four flavors, Tokyo Night's variants, Solarized,
Rose Pine, Everforest, Kanagawa, One Dark and more. The picker always shows the complete,
current list.

## Nerd Font icons

If your terminal uses a [Nerd Font](https://www.nerdfonts.com), dux can draw Nerd Font
icons in place of its plain ones: a repository for the project, a star for standalone rows,
the pull-request and warning marks, the disclosure chevrons, and the serving and
terminals chips in the header. It also draws the pin on an agent's first tab, a bell on
an agent that needs you and a cross on one that failed, an icon for each kind of status
line message, its own checkboxes and radio choices in dialogs, and the markers on the
server screen's log lines (what `dux server` prints to a terminal or a log file stays
plain). By default dux draws the plain set, which looks right in any font and is the one
every screenshot in these docs shows:

![The terminal UI sidebar: three active agents, one of them running three tabs, and a collapsed Inactive tail.](/screens/tui-agent-list-two-line.png)

With the setting on, the terminal UI also rounds the ends of its filled labels: the
highlighted names in messages, the key hints, which become keycaps, the pull-request
banner, the badge counting the lines below a scrolled terminal, the welcome screen's
buttons and step numbers, and the label of the idle screen's tip. Text you copy with
your terminal's own selection then holds the font's rounded-end characters around a
name or a key, where it held spaces or angle brackets with the setting off.

Turn it on or off with the `toggle-nerd-font-icons` command in the terminal UI's
command palette. The change shows at once and is saved for next time. You can also find it as **Nerd
Font icons** in the web UI's Preferences dialog, or set it by hand:

```toml
[ui]
nerd_font_icons = true   # off by default
```

> [!IMPORTANT]
> This needs a Nerd Font (a patched font) set as your terminal's font. Without one the
> icons come out as empty boxes, and highlighted names and key hints sit between boxes
> too; turn the setting off and the plain set returns. It changes the terminal UI only:
> the web UI draws its own icons either way.

## How a theme name is resolved

When you set `theme = "<name>"`, dux looks in this order:

1. A user theme at `<config dir>/themes/<name>.toml`, so your own theme wins over a
   built-in of the same name.
2. The bundled `dux_dark` theme.
3. An [Opaline](https://github.com/hyperb1iss/opaline) built-in (Catppuccin, Nord,
   Dracula and the rest).

> [!NOTE]
> If the name matches nothing, dux still starts: it tells you so and uses a safe default
> theme, so the screen stays readable.

## Writing your own theme

Custom themes are TOML files. Put one at:

- **Linux:** `~/.config/dux/themes/<name>.toml`
- **macOS:** `~/.dux/themes/<name>.toml`

then point your config at it:

```toml
[ui]
theme = "my_theme"   # matches my_theme.toml in the themes directory
```

The file name, without `.toml`, is the theme's id.

> [!TIP]
> Start from the theme dux already uses. Grab
> [`assets/themes/dux_dark.toml`](https://github.com/patrickdappollonio/dux/blob/main/assets/themes/dux_dark.toml)
> from the repository, drop it in your themes directory under a new name, and recolor
> it. It sets a color for every surface dux paints, so none is left undefined.

### The shape of a theme file

Theme files use the Opaline format. These three sections matter most:

```toml
[meta]
name = "My Theme"
author = "you"
variant = "dark"        # or "light"
description = "A custom dux theme"

[palette]
# Name your colors once, reuse them everywhere below.
bg     = "#11111d"
fg     = "#f4f7ff"
accent = "#00d4ff"
pink   = "#ff4fd8"

[tokens]
# dux.* tokens map a color onto a specific dux UI surface.
"dux.app_bg"         = "bg"
"dux.text_fg"        = "fg"
"dux.border_focused" = "accent"
"dux.title_focused"  = "accent"
"dux.selection_bg"   = "pink"
# ...and so on for every surface you want to control.
```

You have two ways to define colors:

- Set `dux.*` tokens yourself to choose the color of each surface: borders, headers,
  selection, diff colors, the status line and the rest. The bundled theme does this.
- Leave them out. dux derives any `dux.*` token you leave out from Opaline's standard
  semantic tokens (`text.*`, `bg.*`, `accent.*`, `border.*`, `code.*`), so a complete,
  standard Opaline theme works in dux as it is, even one written with no thought of dux.

Names inside dialogs (branches, paths, agent and project names) are drawn as small chips:
the dialog background (`dux.overlay_bg`) on the dialog text color (`dux.text_fg`). There is
nothing extra to set.

> [!TIP]
> The cards inside a pane, like the note in the changes pane when a folder has no
> repository, sit on the pane's own background (`dux.app_bg`) with just a border. Set
> `dux.pane_card_bg` to give them a fill of their own.

Save the file and open the theme picker: your theme is listed alongside the built-ins,
labeled as user-authored, with the same live preview. Pick it again after each save to
see your change.
