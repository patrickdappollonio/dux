// Every button is drawn by the button family (`ActionButton`, `SplitButton`,
// `IconButtonGroup`) or by a named shared component built on it. This guard
// reads every source file under `src` (tests excluded) and fails on
//
// - a value import, a lazy import or a re-export of the older base `Button` or
//   `buttonVariants` (`components/ui/button`) or of base-ui's button
//   primitive, outside the files allowed to draw with it, and
// - a native `<button>` element, `createElement("button")`, or a component
//   named as a trigger or a close with no `render=` (which draws a native
//   button of its own), that is not a named exception: a list row, a tab's own part, a tree
//   row, a swatch, a menu's own item and the like, which are not buttons in
//   the family's sense.
//
// Each allowed file and each exception stands for exactly what it names: an
// exception matches one `<button>` by a text its opening tag holds, and an
// entry that no longer matches fails, so a gone one is removed. It reads text,
// not the program: a button built at run time from a variable tag is not seen.
import { readFileSync } from "node:fs"
import { relative } from "node:path"
import { fileURLToPath } from "node:url"
import { describe, expect, it } from "vitest"

import { sourceFilesUnder, withoutComments } from "@/test/sourceFiles"

const srcDir = fileURLToPath(new URL("../", import.meta.url))

/** The files that may draw with the older base, each with why. */
const DRAWS_WITH_BASE: Record<string, string> = {
  "components/ui/button.tsx": "the older base itself",
  "components/ui/action-button.tsx": "the family: ActionButton",
  "components/ui/split-button.tsx": "the family: SplitButton",
  "components/ui/icon-button-group.tsx": "the family: IconButtonGroup",
  "components/HeaderButton.tsx":
    "the pane header's shared button: its purpose and size come from the family, and it owns the header's 40px box it shares with the header's ⋯",
  "components/EllipsisMenuTrigger.tsx":
    "the shared ⋯ menu trigger: its purpose and size come from the family, and each placement owns its box",
  "components/BannerButton.tsx":
    "a banner strip's shared icon control: its purpose and size come from the family, and the strip owns the squared box it shares with its ⋯",
  "components/TabStrip.tsx":
    "the tab strip's shared button, its + and its arrows: its purpose and size come from the family, and the strip owns the box and tone its controls share",
  "components/PaneActionCluster.tsx": "the floating button set: the action cluster in the phone's flap and the theater pill",
  "components/TheaterPill.tsx": "the floating button set: the theater pill's grip",
  "components/MacroPopover.tsx": "the floating button set: the macro button inside the flap and the pill",
  "components/AccessoryBar.tsx":
    "the one exception besides the floating button set: the terminal key row's key caps, keys of a keyboard rather than actions, drawn filled as caps with a latched modifier filled in the primary colour",
}

/** Each native `<button>` that may stand, by file and a text its opening tag holds. */
const NOT_A_FAMILY_BUTTON: { file: string; contains: string; what: string }[] = [
  { file: "components/ui/emptyTypeContract.tsx", contains: "<button />", what: "a type contract, never rendered" },
  { file: "components/ui/emptyTypeContract.tsx", contains: "<button />", what: "a type contract, never rendered" },
  { file: "components/ui/formGroupTypeContract.tsx", contains: "{...field}", what: "a type contract, never rendered" },
  { file: "components/ui/formGroupTypeContract.tsx", contains: "{...field}", what: "a type contract, never rendered" },
  ...[
    ["collapsible", "CollapsiblePrimitive.Trigger"],
    ["dialog", "DialogPrimitive.Trigger"],
    ["dropdown-menu", "MenuPrimitive.Trigger"],
    ["popover", "PopoverPrimitive.Trigger"],
    ["tooltip", "TooltipPrimitive.Trigger"],
  ].map(([file, contains]) => ({
    file: `components/ui/${file}.tsx`,
    contains,
    what: "the app's name for a base-ui trigger, passing its caller's props through: a caller hands it a family button with render=",
  })),
  {
    file: "components/ui/context-menu.tsx",
    contains: "ContextMenuPrimitive.Trigger",
    what: "a context menu's trigger: the area a right-click opens the menu on, not a button",
  },
  { file: "components/ui/select.tsx", contains: "SelectPrimitive.Trigger", what: "a select's own field, which shows its value" },
  {
    file: "components/MacroPopover.tsx",
    contains: "PopoverPrimitive.Close",
    what: "a menu's own item: the macro popover's Edit macros… row, in the floating button set",
  },
  { file: "components/AppMenuSheet.tsx", contains: 'role="menuitem"', what: "a menu's own item: a row of the phone's app menu sheet" },
  { file: "components/ChangeBaseBranchDialog.tsx", contains: 'data-testid="branch-row"', what: "a list row: a branch to pick" },
  {
    file: "components/ChangedFiles.tsx",
    contains: "aria-expanded={expanded}",
    what: "a tree row: a folder in the changed files that opens and closes",
  },
  { file: "components/ChangedFiles.tsx", contains: "onClick={onToggleOpen}", what: "a list's section heading that opens and closes its section" },
  { file: "components/CustomizeWebappDialog.tsx", contains: "aria-label={swatch.label}", what: "a swatch: a favicon colour to pick" },
  { file: "components/CustomizeWebappDialog.tsx", contains: "data-topic={id}", what: "a tab: a topic of the Preferences rail" },
  { file: "components/EditorBody.tsx", contains: "id={searchPick.rowId(p)}", what: "a list row: a file found by the explorer's search" },
  {
    file: "components/EditorStatusBar.tsx",
    contains: "aria-label={`Copy path ${path}`}",
    what: "the status strip's path, which copies itself when pressed: text, underlined on hover",
  },
  { file: "components/EditorTabsStrip.tsx", contains: "aria-label={`Close ${basename}`}", what: "a tab's own part: its close mark" },
  {
    file: "components/EllipsisMenuTrigger.tsx",
    contains: "className={box}",
    what: "a tab's own part: the ⋯ inside an agent or terminal tab's pill",
  },
  { file: "components/FileTree.tsx", contains: "toggle(row.path, row.expandable)", what: "a tree row: a folder of the file tree" },
  { file: "components/FileTree.tsx", contains: "onOpen(row.path)", what: "a tree row: a file of the file tree" },
  { file: "components/FlatAgentList.tsx", contains: "handlers.onSelectSession(session.id)", what: "a list row: an agent" },
  { file: "components/FlatAgentList.tsx", contains: "terminalRowLanding(terminal.id)", what: "a list row: a terminal" },
  { file: "components/FlatAgentList.tsx", contains: "onSelect(terminal.id, owner)", what: "a list row: a terminal row whose every tab is closing" },
  { file: "components/FlatAgentList.tsx", contains: "onClick={onToggle}", what: "a list's section heading that opens and closes its section" },
  { file: "components/FolderBrowseList.tsx", contains: "onCommit(path)", what: "a list row: the folder being browsed, to pick" },
  { file: "components/FolderBrowseList.tsx", contains: "onOpen(entry)", what: "a list row: the folder above" },
  { file: "components/FolderBrowseList.tsx", contains: "onOpen(entry)", what: "a list row: a folder to open" },
  {
    file: "components/MobileShell.tsx",
    contains: "prAriaLabel(shown.number, shown.state)",
    what: "a status chip: the pull request's number in its state's colour, which opens the list of them",
  },
  { file: "components/MoveEntryDialog.tsx", contains: "navigateTo(parentDir(dir))", what: "a list row: the folder above" },
  { file: "components/MoveEntryDialog.tsx", contains: "navigateTo(entry.path)", what: "a list row: a folder to open" },
  { file: "components/NewLauncherDialog.tsx", contains: "data-row-id={row.id}", what: "a list row: a thing to create" },
  { file: "components/NewLauncherDialog.tsx", contains: "onClick={onPick}", what: "a list row: a project to pick" },
  { file: "components/ProjectList.tsx", contains: "aria-labelledby={nameId}", what: "a list row: a project" },
  { file: "components/ProjectShortcutList.tsx", contains: "data-project-shortcut", what: "a list row: a project to pick" },
  {
    file: "components/PullRequestsDialog.tsx",
    contains: "aria-label={`Drag ${prName(pr)}`}",
    what: "a list row's own part: the grip that drags the row",
  },
  { file: "components/PullRequestsDialog.tsx", contains: "group/hidden", what: "a list's section heading that opens and closes its section" },
  { file: "components/Sidebar.tsx", contains: 'data-sidebar="expand-handle"', what: "the sidebar's edge: the handle along it that opens it" },
  { file: "components/StackNewDialog.tsx", contains: "onClick={onActivate}", what: "a list row: a kind of tab to open" },
  {
    file: "components/TaskManagerDialog.tsx",
    contains: "aria-expanded={expanded}",
    what: "a table row's own part: the mark that shows a process's children",
  },
  { file: "components/ViewportDebug.tsx", contains: "setPosition", what: "the viewport debug panel, a developer's readout drawn with inline styles" },
  { file: "components/ViewportDebug.tsx", contains: "onClick={copy}", what: "the viewport debug panel, a developer's readout drawn with inline styles" },
  { file: "components/WorktreesDialog.tsx", contains: "handleSelect(entry)", what: "a list row: a worktree" },
  { file: "components/WorktreesDialog.tsx", contains: "onClick={onSelect}", what: "a list row: a worktree of the person's" },
]

// The older base's module, or the primitive under it, with or without a file ending.
const BASE_PATH = String.raw`(?:@\/components\/ui\/button|\.{1,2}\/(?:[\w.-]+\/)*button|@base-ui\/react\/button)(?:\.[cm]?[jt]sx?)?`
const BASE_IMPORT = new RegExp(
  String.raw`^\s*(?:import|export)\s+(?!type\b)(?:(?!\b(?:import|export)\b)[^;])*?from\s+["']${BASE_PATH}["']`,
  "gm",
)
const BASE_LAZY_IMPORT = new RegExp(String.raw`\bimport\s*\(\s*["']${BASE_PATH}["']\s*\)`, "g")

/** Whether `source` imports or re-exports the older base (or the primitive under it) as a value. */
export function importsBase(source: string): boolean {
  const code = withoutComments(source)
  return [...code.matchAll(BASE_IMPORT), ...code.matchAll(BASE_LAZY_IMPORT)].length > 0
}

// Where the opening tag that starts at `from` ends, past braces and strings.
function tagEnd(source: string, from: number): number {
  let depth = 0
  for (let i = from; i < source.length; i++) {
    const c = source[i]
    if (c === '"' || c === "'" || c === "`") {
      const close = source.indexOf(c, i + 1)
      if (close < 0) return source.length
      i = close
    } else if (c === "{") depth++
    else if (c === "}") depth--
    else if (c === ">" && depth === 0 && source[i - 1] !== "=") return i + 1
  }
  return source.length
}

// A part that draws a native button of its own unless `render=` hands it
// another element, known by its shape: any component whose name ends in
// `Trigger` or `Close`, under the app's own name for it or the primitive's
// (`X.Trigger`). A submenu's trigger is a menu's own item, and an icon by
// such a name is not a part.
const NATIVE_BUTTON_PART = /<((?:[A-Z]\w*\.)?(?:[A-Z]\w*)?(?:Trigger|Close))(?![\w.-])/g
const SUBMENU_TRIGGER = /Sub(?:menu)?Trigger$/

/** The app's own components named as a trigger that draw no native button
 * without a family button in it, each with what it draws. */
const DRAWS_ITS_OWN: Record<string, string> = {
  EllipsisMenuTrigger: "the shared ⋯ menu trigger, drawn with the family",
  SidebarTrigger: "the sidebar's fold button, an ActionButton",
  DisabledTrigger: "the macro button's disabled stand-in: a focusable span around the floating set's button",
  SelectTrigger: "a select's own field, which shows its value",
  TabsTrigger: "a tab",
  ContextMenuTrigger: "the area a right-click opens a context menu on, not a button",
}

// The names a file imports from the icon set.
function iconNames(code: string): Set<string> {
  const names = new Set<string>()
  for (const m of code.matchAll(/import\s*\{([^}]*)\}\s*from\s*["']lucide-react["']/g)) {
    for (const part of m[1].split(",")) {
      const name = part.trim().split(/\s+as\s+/).at(-1)
      if (name) names.add(name)
    }
  }
  return names
}

/** Each native button in `source`: its line and its opening tag's text. */
export function nativeButtons(source: string): { line: number; tag: string }[] {
  const code = withoutComments(source)
  const found: { line: number; tag: string }[] = []
  const at = (index: number, end: number) => ({
    line: code.slice(0, index).split("\n").length,
    tag: code.slice(index, end).replace(/\s+/g, " "),
  })
  for (const m of code.matchAll(/<button(?![\w-])|createElement\(\s*["']button["']/g)) {
    const end = m[0].startsWith("<") ? tagEnd(code, m.index) : code.indexOf(")", m.index) + 1
    found.push(at(m.index, end))
  }
  const icons = iconNames(code)
  for (const m of code.matchAll(NATIVE_BUTTON_PART)) {
    const name = m[1]
    if (SUBMENU_TRIGGER.test(name) || icons.has(name) || name in DRAWS_ITS_OWN) continue
    const hit = at(m.index, tagEnd(code, m.index))
    if (!/\srender=/.test(hit.tag)) found.push(hit)
  }
  return found.sort((a, b) => a.line - b.line)
}

function shippedFiles(): Record<string, string> {
  return Object.fromEntries(sourceFilesUnder(srcDir).map((p) => [relative(srcDir, p), readFileSync(p, "utf8")]))
}

function unmatched(files: Record<string, string>, exceptions: typeof NOT_A_FAMILY_BUTTON) {
  const free = exceptions.map((e) => ({ ...e }))
  const unexplained: string[] = []
  for (const [file, source] of Object.entries(files)) {
    for (const hit of nativeButtons(source)) {
      const at = free.findIndex((e) => e.file === file && hit.tag.includes(e.contains))
      if (at < 0) unexplained.push(`${file}:${hit.line}: ${hit.tag.slice(0, 160)}`)
      else free.splice(at, 1)
    }
  }
  return { unexplained, stale: free.map((e) => `${e.file}: ${e.contains}`) }
}

describe("guard: every button is drawn by the button family", () => {
  it("imports the older base only in the family, its shared pieces and the floating set", () => {
    const files = shippedFiles()
    const importers = Object.entries(files)
      .filter(([, source]) => importsBase(source))
      .map(([file]) => file)
    expect(
      importers.filter((file) => !(file in DRAWS_WITH_BASE)),
      "draw the button with ActionButton, SplitButton or IconButtonGroup, or a named shared component built on them",
    ).toEqual([])
    expect(
      Object.keys(DRAWS_WITH_BASE).filter((file) => !importers.includes(file)),
      "an allowed file no longer draws with the base: remove its entry",
    ).toEqual([])
  })

  it("names only components the app draws with", () => {
    const sources = Object.values(shippedFiles()).join("\n")
    expect(
      Object.keys(DRAWS_ITS_OWN).filter((name) => !new RegExp(`<${name}(?![\\w.-])`).test(sources)),
      "a named component is no longer drawn: remove its entry",
    ).toEqual([])
  })

  it("has no native button but the named exceptions", () => {
    const { unexplained, stale } = unmatched(shippedFiles(), NOT_A_FAMILY_BUTTON)
    expect(unexplained, "draw it with the family, or name it as an exception with what it is").toEqual([])
    expect(stale, "a named exception is gone: remove its entry").toEqual([])
  })

  it("fails on a new import of the base or its variants, and on a new native button", () => {
    expect(importsBase('import { Button } from "@/components/ui/button"')).toBe(true)
    expect(importsBase('import { Button, buttonVariants } from "@/components/ui/button"')).toBe(true)
    expect(importsBase('import { buttonVariants } from "./button"')).toBe(true)
    expect(importsBase('import { Button as B } from "@base-ui/react/button"')).toBe(true)
    expect(importsBase('import type { Button as B } from "@base-ui/react/button"')).toBe(false)
    expect(importsBase('import * as React from "react"\nimport type { Button as B } from "@base-ui/react/button"')).toBe(false)
    expect(importsBase('import { ActionButton } from "@/components/ui/action-button"')).toBe(false)
    expect(importsBase('// import { Button } from "@/components/ui/button"')).toBe(false)
    const files = { "components/X.tsx": '<div>\n  <button type="button" onClick={go}>Go</button>\n</div>' }
    expect(unmatched(files, []).unexplained).toEqual(['components/X.tsx:2: <button type="button" onClick={go}>'])
    expect(nativeButtons('createElement("button", { onClick })')).toHaveLength(1)
    expect(nativeButtons("<ButtonGroup><Buttonish /></ButtonGroup>")).toEqual([])
    expect(nativeButtons("// <button>")).toEqual([])
  })

  it("fails on a re-export of the base, and on a trigger or a close drawn with classes and no family button", () => {
    expect(importsBase('export { Button } from "@/components/ui/button"')).toBe(true)
    expect(importsBase('export { buttonVariants as look } from "./button"')).toBe(true)
    expect(importsBase('export * from "@base-ui/react/button"')).toBe(true)
    expect(importsBase('export type { ButtonProps } from "@/components/ui/button"')).toBe(false)
    expect(importsBase('export { ActionButton } from "@/components/ui/action-button"')).toBe(false)
    for (const tag of [
      '<DropdownMenuTrigger className="h-7 px-2">',
      '<PopoverTrigger\n  aria-label="Open"\n  className="rounded-md">',
      "<DialogClose className={x} />",
      "<Popover.Trigger>",
      "<DialogPrimitive.Close className={x}>",
    ]) {
      expect(nativeButtons(tag), tag).toHaveLength(1)
    }
    for (const tag of [
      '<DropdownMenuTrigger render={<ActionButton purpose="standard">Sort</ActionButton>} />',
      "<PopoverTrigger\n  render={\n    <ActionButton purpose=\"standard\">Go</ActionButton>\n  }\n/>",
      "<DropdownMenuSubTrigger>",
      '<EllipsisMenuTrigger placement="row" aria-label="Row" />',
      "<SelectTrigger className={x}>",
    ]) {
      expect(nativeButtons(tag), tag).toEqual([])
    }
  })

  it("sees the base imported lazily or with a file ending, and any part's trigger or close by its shape", () => {
    expect(importsBase('const { Button } = await import("@/components/ui/button")')).toBe(true)
    expect(importsBase("lazy(() => import('./button'))")).toBe(true)
    expect(importsBase('import { Button } from "@/components/ui/button.tsx"')).toBe(true)
    expect(importsBase('export { buttonVariants } from "./button.ts"')).toBe(true)
    expect(importsBase('const m = await import("@/components/ui/button-group")')).toBe(false)
    expect(importsBase('import("@/components/ui/action-button")')).toBe(false)
    for (const tag of [
      '<HoverCardTrigger className="h-7">',
      "<NavigationMenuTrigger>",
      "<AccordionPrimitive.Trigger className={x}>",
      "<DrawerClose className={x} />",
      "<Menubar.Trigger>",
    ]) {
      expect(nativeButtons(tag), tag).toHaveLength(1)
    }
    for (const tag of [
      "<ContextMenuSubTrigger>",
      "<MenuPrimitive.SubmenuTrigger>",
      'import { PanelLeftClose } from "lucide-react"\n<PanelLeftClose />',
      '<SidebarTrigger label="Fold" />',
    ]) {
      expect(nativeButtons(tag), tag).toEqual([])
    }
  })

  it("holds one exception to one button", () => {
    const files = { "components/X.tsx": '<button aria-label="a" /><button aria-label="a" />' }
    const one = [{ file: "components/X.tsx", contains: 'aria-label="a"', what: "x" }]
    expect(unmatched(files, one).unexplained).toHaveLength(1)
    expect(unmatched({ "components/X.tsx": '<button aria-label="a" />' }, [...one, ...one]).stale).toHaveLength(1)
  })
})
