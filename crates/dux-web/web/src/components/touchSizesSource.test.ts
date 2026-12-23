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
        ["max-md:h-10", "pointer-coarse:h-10"],
        ["max-md:size-10", "pointer-coarse:size-10"],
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
// written only on a row, a bar or a proportion. Each is named here by a text
// that holds its 44px class and occurs `times` times in its file (once unless
// the file repeats the same row), with why it is not a control's touch floor.
// The text is taken out of the line before the line is read again, so a 44px
// class written beside it, in any other control, is still caught.
const ELEVEN = /(?<![\w-])(?:[\w-]+:|\[[^\]\s]*\]:)*(?:size|h|w|min-h|min-w)-(?:11|\[44px\]|\[2\.75rem\])(?![\w-])/

interface Exception {
  file: string
  contains: string
  why: string
  times?: number
}

const NOT_A_CONTROL_FLOOR: Exception[] = [
  { file: "components/FlatAgentList.tsx", contains: "items-start gap-2.5 py-2 pl-2 text-left max-md:min-h-11", why: "a list row: an agent" },
  { file: "components/FolderBrowseList.tsx", contains: "flex min-h-11 items-center gap-2 border-l-2 border-primary/60", why: "a list row: the folder to open" },
  { file: "components/FolderBrowseList.tsx", contains: "flex min-h-11 items-center gap-2 px-3 py-2 text-left text-sm enabled:hover:bg-accent", why: "list rows: the parent and the folders to pick or open", times: 2 },
  { file: "components/ProjectShortcutList.tsx", contains: "disabled:opacity-50 max-md:min-h-11 pointer-coarse:min-h-11", why: "a list row: a project to pick" },
  { file: "components/LanguagePickerList.tsx", contains: "relative flex min-h-11 cursor-pointer items-center gap-2 rounded-sm", why: "a list row: a language to pick" },
  { file: "components/WorktreesDialog.tsx", contains: "flex min-h-11 w-full items-center gap-1 pr-1 hover:bg-accent/60", why: "a list row: a folder whose worktrees are gone" },
  { file: "components/WorktreesDialog.tsx", contains: "flex min-h-11 w-full items-center gap-1 pr-1 md:pointer-coarse:min-h-10", why: "a list row: a worktree" },
  { file: "components/WorktreesDialog.tsx", contains: "flex min-h-11 w-full items-center pr-1 md:pointer-coarse:min-h-10", why: "a list row: a worktree of the person's" },
  { file: "components/WorktreesDialog.tsx", contains: "flex min-h-11 w-full items-center gap-1 pr-1 md:min-h-0", why: "list rows that cannot be picked but have a menu: dux's worktrees removed here only, dux's removed elsewhere, and those whose maker dux cannot tell, the ones it removes and the ones it never does", times: 4 },
  { file: "components/WorktreesDialog.tsx", contains: "flex min-h-11 min-w-0 flex-1 items-center gap-x-2.5", why: "list rows' bodies: the worktrees to pick, dux's and the person's", times: 2 },
  { file: "components/WorktreesDialog.tsx", contains: "flex min-h-11 cursor-not-allowed items-center gap-x-2.5", why: "list rows: worktrees that cannot be picked", times: 4 },
  { file: "components/AppMenuSheet.tsx", contains: "flex min-h-11 w-full items-center gap-3 px-4", why: "a menu's item: a row of the phone's app menu sheet" },
  { file: "components/ui/dropdown-menu.tsx", contains: "group/dropdown-menu-item relative flex min-h-11", why: "a menu's items" },
  { file: "components/ui/dropdown-menu.tsx", contains: "`flex min-h-11 cursor-default items-center gap-1.5 rounded-md px-1.5 py-1", why: "a menu's submenu trigger" },
  { file: "components/ui/dropdown-menu.tsx", contains: "`relative flex min-h-11 cursor-default items-center gap-1.5 rounded-md py-1 pr-8 pl-1.5", why: "a menu's checkbox and radio items", times: 2 },
  { file: "components/ui/context-menu.tsx", contains: "group/context-menu-item relative flex min-h-11", why: "a context menu's items" },
  { file: "components/ui/context-menu.tsx", contains: "`flex min-h-11 cursor-default items-center gap-1.5 rounded-md px-1.5 py-1", why: "a context menu's submenu trigger" },
  { file: "components/ui/context-menu.tsx", contains: "`relative flex min-h-11 cursor-default items-center gap-1.5 rounded-md py-1 pr-8 pl-1.5", why: "a context menu's checkbox and radio items", times: 2 },
  { file: "components/ui/select.tsx", contains: "`relative flex min-h-11 w-full cursor-default", why: "a select's options" },
  { file: "components/ui/command.tsx", contains: "group/command-item relative flex min-h-11", why: "a command list's items" },
  { file: "components/ChangedFiles.tsx", contains: 'const TOUCH_MIN_HEIGHT = "max-md:min-h-11 pointer-coarse:min-h-10 max-md:pointer-coarse:min-h-11"', why: "a tree's section heading row" },
  { file: "components/ChangedFiles.tsx", contains: "py-1 hover:bg-muted max-md:min-h-11", why: "a tree row: a changed file or folder" },
  { file: "components/ChangedFiles.tsx", contains: "px-1 py-1 text-sm max-md:min-h-11", why: "a tree row: a folder whose contents could not be read" },
  { file: "components/MobileShell.tsx", contains: '<header data-toast-clear className="flex h-11 shrink-0', why: "the phone's top bar, which holds 40px controls", times: 2 },
  { file: "components/StoppedAgentParts.tsx", contains: "flex min-h-9 pointer-coarse:min-h-11 shrink-0", why: "a band across the pane, which holds 40px controls" },
  { file: "components/ui/split-button.tsx", contains: 'xl: "w-11"', why: "an xl arrow is one step wider than its 40px height on a computer: a proportion, not a touch floor" },
]

function elevens(files: Record<string, string>, exceptions: Exception[]) {
  const unexplained: string[] = []
  const wrongCount: string[] = []
  for (const [file, source] of Object.entries(files)) {
    let left = source
    for (const e of exceptions.filter((x) => x.file === file)) {
      const times = e.times ?? 1
      const found = source.split(e.contains).length - 1
      if (found !== times) wrongCount.push(`${file}: ${e.contains} (${found} places, named for ${times})`)
      left = left.split(e.contains).join(" ".repeat(e.contains.length))
    }
    left.split("\n").forEach((line, i) => {
      if (ELEVEN.test(line)) unexplained.push(`${file}:${i + 1}: ${source.split("\n")[i]!.trim().slice(0, 160)}`)
    })
  }
  const absent = exceptions.filter((e) => !(e.file in files)).map((e) => `${e.file}: ${e.contains}`)
  return { unexplained, wrongCount: [...wrongCount, ...absent] }
}

describe("no control takes a 44px touch floor", () => {
  it("writes 44px only on the named rows, bars and proportions", () => {
    const srcDir = fileURLToPath(new URL("../", import.meta.url))
    const files = Object.fromEntries(
      sourceFilesUnder(srcDir).map((p) => [relative(srcDir, p), readFileSync(p, "utf8")]),
    )
    const { unexplained, wrongCount } = elevens(files, NOT_A_CONTROL_FLOOR)
    expect(unexplained, "a control's touch size is 40px (10 units); a row or a bar is named here with why").toEqual([])
    expect(wrongCount, "a named exception matches other than the places it names: make its text match exactly them").toEqual([])
  })

  it("sees a 44px size behind any variant, and not a 40px one", () => {
    for (const cls of ["max-md:size-11", "pointer-coarse:w-11", "md:pointer-coarse:min-h-11", "h-[44px]", "min-w-11"]) {
      expect(elevens({ "components/X.tsx": `className="${cls}"` }, []).unexplained, cls).toHaveLength(1)
    }
    for (const cls of ["max-md:size-10", "w-110", "gap-11x", "pl-11"]) {
      expect(elevens({ "components/X.tsx": `className="${cls}"` }, []).unexplained, cls).toEqual([])
    }
  })

  it("still catches a control written on the same line as a named row", () => {
    const row = "flex min-h-11 items-center"
    const named = [{ file: "components/X.tsx", contains: row, why: "a list row" }]
    const beside = `<div className="${row}"><button className="flex min-h-11 pointer-coarse:min-h-11" /></div>`
    expect(elevens({ "components/X.tsx": `<div className="${row}" />` }, named)).toEqual({ unexplained: [], wrongCount: [] })
    expect(elevens({ "components/X.tsx": beside }, named).unexplained).toHaveLength(1)
  })

  it("rejects a name that matches more or fewer places than it says", () => {
    const named = [{ file: "components/X.tsx", contains: "flex min-h-11", why: "a list row" }]
    const twice = "flex min-h-11 a\nflex min-h-11 b"
    expect(elevens({ "components/X.tsx": twice }, named).wrongCount).toHaveLength(1)
    expect(elevens({ "components/X.tsx": "min-h-10" }, named).wrongCount).toHaveLength(1)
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
