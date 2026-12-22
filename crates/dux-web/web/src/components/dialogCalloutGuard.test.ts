import { readFileSync } from "node:fs"
import { relative } from "node:path"
import { fileURLToPath } from "node:url"
import { describe, expect, it } from "vitest"

import { sourceFilesUnder, withoutComments } from "@/test/sourceFiles"

// A dialog's warning, refusal or destructive consequence about its whole action
// is a `DialogCallout`, and a field's own message is field text. This guard
// reads the source (tests excluded, comments dropped) and fails on a bare
// `text-destructive` or `text-dux-warning` class in:
// - a file that uses `DialogCallout`, and a dialog (a file that renders
//   `<Modal`) that uses it or imports a file that does, so a dialog that draws
//   its callout through a child component is held to it too, together with the
//   component files it imports (the owner is the dialog, so a note drawn by a
//   shared child is found through every dialog that shows it);
// - any dialog, for the yellow class, callout or not: a dialog that goes back to
//   bare yellow text leaves no trace in what it imports.
// Each occurrence is matched by one entry below that names the owner, the file,
// the text of the line and the reason. An occurrence with no entry fails, and so
// does an entry that no occurrence matches. A file joins the guard by importing
// the callout or by rendering `<Modal`, so it has no list of files.
//
// What it cannot see, because it reads text and not the program:
// - bare red in a dialog that has no callout and imports none: `errorLineGuard.test.ts`
//   holds every bare red class in the source to a named reason;
// - a callout reached through two imports, or a colour reached through a file a
//   dialog imports by a relative path other than `./`;
// - a state variant such as `hover:text-destructive`, deliberately not counted,
//   or one with a slash such as `text-destructive/90`;
// - a colour painted another way: a style attribute, `text-red-*`, or a class
//   built from parts at runtime;
// - the reasons themselves, which only a reviewer can check.

const root = fileURLToPath(new URL("../", import.meta.url))

const RED = /(?<![:\w/-])text-destructive(?![\w/-])/
const YELLOW = /(?<![:\w/-])text-dux-warning(?![\w/-])/

export interface Source {
  file: string
  source: string
}

export interface Hit {
  owner: string
  file: string
  line: string
}

// The files that draw the callout and the notice, which hold the colours in
// their own look; never an owner and never followed.
const PRIMITIVES = new Set([
  "components/DialogCallout.tsx",
  "components/Notice.tsx",
  "components/ErrorLine.tsx",
])

const usesCallout = (source: string) => /\bDialogCallout\b/.test(withoutComments(source))
const isDialog = (source: string) => /<Modal\b/.test(withoutComments(source))

// The component files a source imports, as "components/Name.tsx".
function importedComponents(source: string): string[] {
  const named = [...withoutComments(source).matchAll(/from\s+"(?:@\/components\/|\.\/)([A-Za-z0-9]+)"/g)]
  return named.map((m) => `components/${m[1]}.tsx`)
}

function linesWith(pattern: RegExp, source: string): string[] {
  return withoutComments(source)
    .split("\n")
    .filter((line) => pattern.test(line))
    .map((line) => line.trim())
}

export function colouredLines(source: string): string[] {
  return linesWith(new RegExp(`${RED.source}|${YELLOW.source}`), source)
}

export function findHits(files: Source[]): Hit[] {
  const byFile = new Map(files.map((f) => [f.file, f]))
  const draws = new Set(files.filter((f) => !PRIMITIVES.has(f.file) && usesCallout(f.source)).map((f) => f.file))
  const hits: Hit[] = []
  const add = (owner: string, file: string, lines: string[]) =>
    lines.forEach((line) => hits.push({ owner, file, line }))

  for (const { file, source } of files) {
    if (PRIMITIVES.has(file)) continue
    const dialog = isDialog(source)
    const children = importedComponents(source).filter((c) => byFile.has(c) && !PRIMITIVES.has(c))
    const covered = draws.has(file) || (dialog && children.some((c) => draws.has(c)))
    if (covered) {
      add(file, file, colouredLines(source))
      // A file that is not a dialog is held to it as itself, so it is read once
      // here and again as a child of each dialog that shows it.
      if (dialog) children.forEach((c) => add(file, c, colouredLines(byFile.get(c)!.source)))
    } else if (dialog) {
      add(file, file, linesWith(YELLOW, source))
    }
  }
  return hits
}

interface Allowed extends Hit {
  reason: string
}

const REBUILT =
  "this dialog is being rebuilt by another agent, which decides how its own lines are drawn; they stay bare red until then"
const ROW_TAG = "a tag on a list row, a fact about that row and not a statement about the dialog's action"
const FIELD_HELP = "a note under a field about that field, not the dialog's action"
const ALLOWED: Allowed[] = [
  { owner: "components/DeleteProjectDialog.tsx", file: "components/WorktreeFilesNote.tsx", line: '"text-destructive"', reason: `the uncommitted-files lines beside the callout the driven-elsewhere section draws; ${REBUILT}` },
  { owner: "components/DeleteSessionDialog.tsx", file: "components/DeleteSessionDialog.tsx", line: 'return <p className="text-sm text-destructive">', reason: "the branch warning of Delete agent, which is outside this change and keeps its own lines as they were" },
  { owner: "components/DeleteSessionDialog.tsx", file: "components/WorktreeFilesNote.tsx", line: '"text-destructive"', reason: "the uncommitted-files lines of Delete agent, which is outside this change and keeps its own lines as they were" },
  { owner: "components/DeleteSessionDialog.tsx", file: "components/StatusPill.tsx", line: "text-dux-warning", reason: "the icon of a status pill, a fact about an agent's state that Delete agent shows in its list" },
  { owner: "components/AgentInfoDialog.tsx", file: "components/AgentInfoDialog.tsx", line: '<p className="flex items-center gap-1.5 text-xs text-dux-warning">', reason: "a status fact the info dialog reports (the folder is missing), not a statement about an action" },
  { owner: "components/AgentInfoDialog.tsx", file: "components/AgentInfoDialog.tsx", line: '<p className="flex items-center gap-1.5 text-xs text-dux-warning">', reason: "a status fact the info dialog reports (the branch changed since creation), not a statement about an action" },
  { owner: "components/ProjectInfoDialog.tsx", file: "components/ProjectInfoDialog.tsx", line: 'branch.warn ? "text-dux-warning"', reason: "the colour of a branch name that drifted, a status fact in the info dialog" },
  { owner: "components/ProjectsDialog.tsx", file: "components/ProjectsDialog.tsx", line: '<span className="flex shrink-0 items-center gap-1 text-dux-warning">', reason: ROW_TAG },
  { owner: "components/WorktreesDialog.tsx", file: "components/WorktreesDialog.tsx", line: "text-xs text-dux-warning max-md:basis-full", reason: ROW_TAG },
  { owner: "components/AddProjectDialog.tsx", file: "components/AddProjectDialog.tsx", line: '? "text-dux-warning"', reason: FIELD_HELP },
  { owner: "components/CustomizeWebappDialog.tsx", file: "components/CustomizeWebappDialog.tsx", line: '<p role="status" className="text-xs text-dux-warning">', reason: "what part of a save went through, announced as a status; this dialog is not one the callout change covers" },
]

// Match each hit to one entry; what is left over on either side is wrong.
export function unmatched(found: Hit[], allowed: Allowed[]) {
  const free = [...allowed]
  const unexplained: string[] = []
  for (const hit of found) {
    const at = free.findIndex((a) => a.owner === hit.owner && a.file === hit.file && hit.line.includes(a.line))
    if (at === -1) unexplained.push(`${hit.owner} (${hit.file}): ${hit.line}`)
    else free.splice(at, 1)
  }
  return { unexplained, stale: free.map((a) => `${a.owner} (${a.file}): ${a.line}`) }
}

function source(file: string, text: string): Source {
  return { file, source: text }
}
const dialog = (name: string, body: string, imports = "") =>
  source(`components/${name}.tsx`, `${imports}\nexport const D = () => <Modal>${body}</Modal>`)

describe("a dialog draws its statements in the callout", () => {
  it("holds the whole tree to its named allowances", () => {
    const files = sourceFilesUnder(root).map((path) => ({
      file: relative(root, path),
      source: readFileSync(path, "utf8"),
    }))
    expect(files.some((f) => f.file === "components/AttachedSection.tsx" && usesCallout(f.source))).toBe(true)
    const { unexplained, stale } = unmatched(findHits(files), ALLOWED)
    expect(unexplained, "say it in the DialogCallout, or allow this occurrence with its reason").toEqual([])
    expect(stale, "an allowed occurrence is gone: remove its entry").toEqual([])
  })

  it("sees both colours and ignores variants and comments", () => {
    expect(colouredLines(`<p className="text-sm text-destructive">x</p>`)).toHaveLength(1)
    expect(colouredLines(`<p className={cn("a", on && "text-dux-warning")} />`)).toHaveLength(1)
    expect(colouredLines(`<b className="hover:text-destructive text-destructive/70 text-dux-warning-x" />`)).toEqual([])
    expect(colouredLines(`// text-destructive\n/* text-dux-warning */`)).toEqual([])
  })

  it("holds a file that uses the callout to it", () => {
    const hits = findHits([
      dialog("A", `<DialogCallout>x</DialogCallout><p className="text-destructive">y</p>`, `import { DialogCallout } from "@/components/DialogCallout"`),
    ])
    expect(hits.map((h) => h.owner)).toEqual(["components/A.tsx"])
  })

  // The Delete project and Remove project dialogs draw their callout through
  // the driven-elsewhere section, a component of its own.
  it("holds a dialog that draws its callout through a child, and the child's own colours with it", () => {
    const child = source(
      "components/Section.tsx",
      `import { DialogCallout } from "@/components/DialogCallout"\nexport const S = () => <DialogCallout>x</DialogCallout>`,
    )
    const note = source("components/Note.tsx", `export const N = () => <p className="text-destructive">lost</p>`)
    const hits = findHits([
      dialog(
        "Delete",
        `<Section /><Note /><b className="text-dux-warning">w</b>`,
        `import { S } from "@/components/Section"\nimport { N } from "@/components/Note"`,
      ),
      child,
      note,
    ])
    expect(hits.map((h) => `${h.owner} ${h.file}`)).toEqual([
      "components/Delete.tsx components/Delete.tsx",
      "components/Delete.tsx components/Note.tsx",
    ])
  })

  it("does not follow a child of a dialog that draws no callout", () => {
    const note = source("components/Note.tsx", `export const N = () => <p className="text-destructive">lost</p>`)
    expect(findHits([dialog("Plain", `<Note />`, `import { N } from "@/components/Note"`), note])).toEqual([])
  })

  // A dialog that goes back to bare yellow text is caught even when it no longer
  // imports the callout.
  it("holds any dialog to the yellow class, callout or not", () => {
    const hits = findHits([dialog("Back", `<p className="text-sm text-dux-warning">careful</p>`)])
    expect(hits.map((h) => h.owner)).toEqual(["components/Back.tsx"])
  })

  it("leaves bare red in a dialog with no callout to the red guard, and yellow outside a dialog alone", () => {
    expect(findHits([dialog("Red", `<p className="text-destructive">no</p>`)])).toEqual([])
    expect(findHits([source("components/Row.tsx", `<span className="text-dux-warning">tag</span>`)])).toEqual([])
  })

  it("holds one entry to one occurrence", () => {
    const hit = { owner: "o", file: "f", line: '<p className="text-destructive">' }
    const entry = { ...hit, line: "text-destructive", reason: "x" }
    expect(unmatched([hit, hit], [entry]).unexplained).toHaveLength(1)
    expect(unmatched([hit], [entry, entry]).stale).toHaveLength(1)
  })
})
