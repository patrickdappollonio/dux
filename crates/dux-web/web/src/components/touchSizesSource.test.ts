import { readFileSync } from "node:fs"
import { relative } from "node:path"
import { fileURLToPath } from "node:url"
import { describe, expect, it } from "vitest"

import { sourceFilesUnder } from "@/test/sourceFiles"

// Sites whose only touch rule is a class the markup renders in every test
// harness differently (or not at all). jsdom cannot evaluate media queries, so
// the class text is what is pinned: the narrow-screen half and the coarse-pointer
// half must both be on the control, or a touch tablet gets the mouse size.

const read = (file: string) =>
  readFileSync(new URL(`./${file}`, import.meta.url), "utf8")

// The element holding `marker`: from the nearest `<tag` before it to the next
// closing tag (or, for a `const`, the rest of its line).
function openingTag(src: string, marker: string, tag: string): string {
  const at = src.indexOf(marker)
  expect(at, `${marker} is missing`).toBeGreaterThan(-1)
  if (tag === "const") return src.slice(at, src.indexOf("\n", at))
  const start = src.lastIndexOf(tag, at)
  const end = src.indexOf("</", at)
  return src.slice(start, end)
}

function classStringsWith(src: string, needle: string): string[] {
  return (src.match(/(["`])(?:(?!\1)[^\n])*\1/g) ?? []).filter((s) =>
    s.includes(needle),
  )
}

const BUTTON_FLOOR = ["max-md:min-h-10", "pointer-coarse:min-h-10"]

describe("every narrow-screen touch size has its coarse-pointer twin", () => {
  const files = [
    "AgentNotFound.tsx",
    "RouteNotFoundScreen.tsx",
    "NotRunningCard.tsx",
    "AddProjectDialog.tsx",
    "CreateAgentDialog.tsx",
    "CloneProjectDialog.tsx",
    "NewLauncherDialog.tsx",
    "ProjectList.tsx",
    "modal/Modal.tsx",
    "modal/ModalFooter.tsx",
    "CustomizeWebappDialog.tsx",
    "WorktreesDialog.tsx",
    "MoveEntryDialog.tsx",
    "ChangeBaseBranchDialog.tsx",
    "FolderBrowseList.tsx",
    "ListDetailDialog.tsx",
    "SegmentedChoice.tsx",
    "ellipsisPlacements.ts",
  ]
  for (const file of files) {
    it(`${file} gives a finger what a phone gets`, () => {
      const src = read(file)
      for (const [narrow, coarse] of [
        ["max-md:min-h-10", "pointer-coarse:min-h-10"],
        ["max-md:min-h-11", "pointer-coarse:min-h-11"],
        ["max-md:h-10", "pointer-coarse:h-10"],
        ["max-md:size-10", "pointer-coarse:size-10"],
        ["max-md:size-11", "pointer-coarse:size-11"],
        ["max-md:after:block", "pointer-coarse:after:block"],
      ]) {
        for (const cls of classStringsWith(src, narrow)) {
          expect(cls, `${narrow} without ${coarse}`).toContain(coarse)
        }
      }
    })
  }

  it("SegmentedChoice.tsx carries both narrow height and hit-area classes to guard", () => {
    const src = read("SegmentedChoice.tsx")
    expect(classStringsWith(src, "max-md:h-10").length).toBeGreaterThan(0)
    expect(classStringsWith(src, "max-md:after:block").length).toBeGreaterThan(0)
  })

  it("keeps the picker rows tall for a finger at any width and compact only for a mouse", () => {
    expect(
      read("FolderBrowseList.tsx"),
      "a folder row is still compact at tablet width",
    ).not.toMatch(/(?<![:\w-])md:min-h-0/)
    for (const file of ["FolderBrowseList.tsx", "WorktreesDialog.tsx"]) {
      const src = read(file)
      expect(src).toContain("md:pointer-coarse:min-h-10")
      expect(src).toContain("md:not-pointer-coarse:min-h-0")
    }
  })
})

// A control's touch size is 40px: a 44px one (an 11-unit or 44px size) is
// written only on a row, a bar or a proportion, each named here by a text its
// line holds and why it is not a control's touch floor.
const ELEVEN = /(?<![\w-])(?:[\w-]+:|\[[^\]\s]*\]:)*(?:size|h|w|min-h|min-w)-(?:11|\[44px\]|\[2\.75rem\])(?![\w-])/

const NOT_A_CONTROL_FLOOR: { file: string; contains: string; why: string }[] = [
  { file: "components/FlatAgentList.tsx", contains: "touch-manipulation items-start", why: "a list row: an agent" },
  { file: "components/FolderBrowseList.tsx", contains: "flex min-h-11 items-center gap-2", why: "list rows: folders to pick or open" },
  { file: "components/ProjectShortcutList.tsx", contains: "enabled:hover:bg-accent", why: "a list row: a project to pick" },
  { file: "components/LanguagePickerList.tsx", contains: "data-selected:bg-muted", why: "a list row: a language to pick" },
  { file: "components/WorktreesDialog.tsx", contains: "flex min-h-11", why: "list rows: worktrees" },
  { file: "components/AppMenuSheet.tsx", contains: "flex min-h-11 w-full items-center gap-3 px-4", why: "a menu's item: a row of the phone's app menu sheet" },
  { file: "components/ui/dropdown-menu.tsx", contains: "MENU_ITEM_TOUCH_HEIGHT_CLASS", why: "a menu's items" },
  { file: "components/ui/context-menu.tsx", contains: "MENU_ITEM_TOUCH_HEIGHT_CLASS", why: "a context menu's items" },
  { file: "components/ui/select.tsx", contains: "MENU_ITEM_TOUCH_HEIGHT_CLASS", why: "a select's options" },
  { file: "components/ui/command.tsx", contains: "MENU_ITEM_TOUCH_HEIGHT_CLASS", why: "a command list's items" },
  { file: "components/ChangedFiles.tsx", contains: "const TOUCH_MIN_HEIGHT", why: "a tree's section heading row" },
  { file: "components/ChangedFiles.tsx", contains: "self-stretch rounded border border-transparent", why: "a tree row's body: the folder's name, which opens and closes it" },
  { file: "components/ChangedFiles.tsx", contains: "group flex items-center gap-2 rounded pr-1", why: "a tree row: a changed file or folder" },
  { file: "components/ChangedFiles.tsx", contains: "flex items-center gap-2 rounded px-1 py-1 text-sm", why: "a tree row: a folder whose contents could not be read" },
  { file: "components/MobileShell.tsx", contains: "<header data-toast-clear", why: "the phone's top bar, which holds 40px controls" },
  { file: "components/StoppedAgentParts.tsx", contains: "flex min-h-9 pointer-coarse:min-h-11 shrink-0", why: "a band across the pane, which holds 40px controls" },
  { file: "components/ui/split-button.tsx", contains: "const ARROW_WIDTH", why: "an xl arrow is one step wider than its 40px height on every device: a proportion, not a touch floor" },
]

function elevens(files: Record<string, string>, exceptions: typeof NOT_A_CONTROL_FLOOR) {
  const used = new Set<number>()
  const unexplained: string[] = []
  for (const [file, source] of Object.entries(files)) {
    source.split("\n").forEach((line, i) => {
      if (!ELEVEN.test(line)) return
      const at = exceptions.findIndex((e) => e.file === file && line.includes(e.contains))
      if (at < 0) unexplained.push(`${file}:${i + 1}: ${line.trim().slice(0, 160)}`)
      else used.add(at)
    })
  }
  const stale = exceptions.filter((_, i) => !used.has(i)).map((e) => `${e.file}: ${e.contains}`)
  return { unexplained, stale }
}

describe("no control takes a 44px touch floor", () => {
  it("writes 44px only on the named rows, bars and proportions", () => {
    const srcDir = fileURLToPath(new URL("../", import.meta.url))
    const files = Object.fromEntries(
      sourceFilesUnder(srcDir).map((p) => [relative(srcDir, p), readFileSync(p, "utf8")]),
    )
    const { unexplained, stale } = elevens(files, NOT_A_CONTROL_FLOOR)
    expect(unexplained, "a control's touch size is 40px (10 units); a row or a bar is named here with why").toEqual([])
    expect(stale, "a named exception is gone: remove its entry").toEqual([])
  })

  it("sees a 44px size behind any variant, and not a 40px one", () => {
    for (const cls of ["max-md:size-11", "pointer-coarse:w-11", "md:pointer-coarse:min-h-11", "h-[44px]", "min-w-11"]) {
      expect(elevens({ "components/X.tsx": `className="${cls}"` }, []).unexplained, cls).toHaveLength(1)
    }
    for (const cls of ["max-md:size-10", "w-110", "gap-11x", "pl-11"]) {
      expect(elevens({ "components/X.tsx": `className="${cls}"` }, []).unexplained, cls).toEqual([])
    }
  })
})

describe("controls that had no touch size at all", () => {
  const cases: [string, string, string, string[]][] = [
    ["MacroPopover.tsx", "onClick={openDialog}", "<PopoverPrimitive.Close", BUTTON_FLOOR],
    ["FlatAgentList.tsx", "aria-expanded={open}", "<button", BUTTON_FLOOR],
  ]
  for (const [file, marker, tag, classes] of cases) {
    it(`${file} ${marker}`, () => {
      const el = openingTag(read(file), marker, tag)
      for (const cls of classes) expect(el, `missing ${cls}`).toContain(cls)
    })
  }
})
