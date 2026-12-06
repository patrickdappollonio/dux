// A quiet button (no border or fill at rest) reads as an action only beside
// other controls: in a toolbar, a menu, a tab strip or a list, or next to a
// bordered button. Alone on a row of a dialog, form, card, panel or empty state
// it reads as plain text, so there it is a standard button. This guard parses
// every shipped source file and fails on a quiet button with words that is the
// only control on its row, naming the file and line.
//
// Quiet is `ActionButton purpose="quiet"` without `iconOnly`, and the older
// `Button variant="ghost"`, also when a trigger draws it through `render`.
// The row is found from the button's place in the markup:
//
// - wrappers that hold nothing but the button are climbed through;
// - in a table row, or a host element laid out as a row (`flex` or
//   `inline-flex`, not `flex-col`), the row is its children, and the button is
//   alone when none of the others is a control;
// - anywhere else (a column, a grid, a fragment, another component's children)
//   each child is a row of its own, so the button is alone.
//
// Inside a toolbar, menu, tab strip or list (by role or by element) it passes.
// It reads one file's markup at a time, so it cannot see:
//
// - a button that is all its component returns: where it is drawn is in
//   another file, so it passes;
// - a row laid out by a class it cannot read (a variable, a stylesheet);
// - a button whose look is chosen at run time (`variant={look}`);
// - test files, which it skips.
import { readFileSync } from "node:fs"
import { relative } from "node:path"
import { fileURLToPath } from "node:url"
import ts from "typescript"
import { describe, expect, it } from "vitest"

import { sourceFilesUnder } from "@/test/sourceFiles"

const srcDir = fileURLToPath(new URL("../../", import.meta.url))

type Jsx = ts.JsxElement | ts.JsxSelfClosingElement | ts.JsxFragment

export interface LoneQuiet {
  line: number
  words: string
}

const CONTROL = /^(?:button|a|input|select|textarea|(?:[A-Z]\w*)?(?:Button|Trigger|Input|Select|Checkbox|Switch|Textarea|Field|Choice|Picker|Link))$/
const QUIET_PLACE = /^(?:li|ul|ol|nav|menu|(?:[A-Z]\w*)?(?:Menu|MenuGroup|List|ListItem|Tabs|TabsList|Toolbar|ButtonGroup))$/
// A popup's content is drawn elsewhere, so it shares no row with its trigger.
const POPUP = /^(?:[A-Z]\w*)?(?:Content|Portal)$/
const QUIET_ROLE = new Set(["toolbar", "menu", "menubar", "tablist", "list", "listbox", "listitem", "tree", "grid", "row"])

function opening(node: Jsx): ts.JsxOpeningLikeElement | null {
  if (ts.isJsxElement(node)) return node.openingElement
  if (ts.isJsxSelfClosingElement(node)) return node
  return null
}

function tagName(node: Jsx): string {
  const open = opening(node)
  return open === null ? "" : open.tagName.getText()
}

function attr(open: ts.JsxOpeningLikeElement, name: string): ts.JsxAttribute | undefined {
  return open.attributes.properties.find(
    (p): p is ts.JsxAttribute => ts.isJsxAttribute(p) && p.name.getText() === name,
  )
}

/** The literal text of an attribute (`a="x"`, `a={"x"}`), or null when it is not one. */
function literal(open: ts.JsxOpeningLikeElement, name: string): string | null {
  const init = attr(open, name)?.initializer
  if (init === undefined) return null
  if (ts.isStringLiteral(init)) return init.text
  if (ts.isJsxExpression(init) && init.expression !== undefined && ts.isStringLiteralLike(init.expression)) {
    return init.expression.text
  }
  return null
}

/** Every string literal inside an attribute's value: a class list however it is put together. */
function strings(open: ts.JsxOpeningLikeElement, name: string): string {
  const init = attr(open, name)?.initializer
  if (init === undefined) return ""
  const out: string[] = []
  const visit = (n: ts.Node) => {
    if (ts.isStringLiteralLike(n)) out.push(n.text)
    n.forEachChild(visit)
  }
  visit(init)
  return out.join(" ")
}

function isQuietLook(open: ts.JsxOpeningLikeElement): boolean {
  const tag = open.tagName.getText()
  if (tag === "ActionButton") return literal(open, "purpose") === "quiet" && attr(open, "iconOnly") === undefined
  return tag === "Button" && literal(open, "variant") === "ghost"
}

/** The quiet look drawn by this element: its own, or the one its `render` prop draws. */
function drawsQuiet(node: Jsx): boolean {
  const open = opening(node)
  if (open === null) return false
  if (isQuietLook(open)) return true
  const init = attr(open, "render")?.initializer
  const drawn = init !== undefined && ts.isJsxExpression(init) ? init.expression : undefined
  return drawn !== undefined && (ts.isJsxElement(drawn) || ts.isJsxSelfClosingElement(drawn)) && isQuietLook(opening(drawn)!)
}

/** The words a person sees in children; an element with no children is an icon,
 * and words a sighted reader cannot see (`sr-only`) are not counted. */
function visibleWords(children: readonly ts.JsxChild[]): string {
  return children.map(childWords).join(" ").replace(/\s+/g, " ").trim()
}

function childWords(child: ts.Node): string {
  if (ts.isJsxText(child)) return child.text
  if (ts.isJsxExpression(child)) return child.expression === undefined ? "" : childWords(child.expression)
  if (ts.isParenthesizedExpression(child)) return childWords(child.expression)
  if (ts.isConditionalExpression(child)) return `${childWords(child.whenTrue)} ${childWords(child.whenFalse)}`
  if (ts.isBinaryExpression(child) && child.operatorToken.kind === ts.SyntaxKind.AmpersandAmpersandToken) {
    return childWords(child.right)
  }
  if (ts.isJsxSelfClosingElement(child)) return ""
  if (ts.isJsxElement(child)) {
    if (/(?:^|\s)sr-only(?:\s|$)/.test(strings(child.openingElement, "className"))) return ""
    return visibleWords(child.children)
  }
  if (ts.isJsxFragment(child)) return visibleWords(child.children)
  if (child.kind === ts.SyntaxKind.NullKeyword || (ts.isIdentifier(child) && child.text === "undefined")) return ""
  return `{${child.getText()}}`
}

/** The children that count: no whitespace text, no empty `{}`. */
function meaningful(children: readonly ts.JsxChild[]): ts.JsxChild[] {
  return children.filter(
    (c) => !(ts.isJsxText(c) && c.containsOnlyTriviaWhiteSpaces) && !(ts.isJsxExpression(c) && c.expression === undefined),
  )
}

/** The JSX element or fragment that holds `node` as a child, through `{…}`,
 * parentheses, `cond && …` and `cond ? … : …`; null when it is not a child. */
function holder(node: ts.Node): { parent: Jsx; child: ts.JsxChild } | null {
  let cur: ts.Node = node
  for (;;) {
    const p = cur.parent
    if (p === undefined) return null
    if (ts.isJsxElement(p) || ts.isJsxFragment(p)) return { parent: p, child: cur as ts.JsxChild }
    if (ts.isJsxExpression(p) && ts.isJsxAttribute(p.parent)) return null
    if (
      ts.isJsxExpression(p) ||
      ts.isParenthesizedExpression(p) ||
      ts.isConditionalExpression(p) ||
      (ts.isBinaryExpression(p) && p.right === cur)
    ) {
      cur = p
      continue
    }
    return null
  }
}

function hasControl(node: ts.Node): boolean {
  let found = false
  const visit = (n: ts.Node) => {
    if (found) return
    if ((ts.isJsxOpeningElement(n) || ts.isJsxSelfClosingElement(n)) && CONTROL.test(n.tagName.getText())) {
      found = true
      return
    }
    n.forEachChild(visit)
  }
  visit(node)
  return found
}

function isQuietPlace(node: Jsx): boolean {
  const open = opening(node)
  if (open === null) return false
  const role = literal(open, "role")
  return QUIET_PLACE.test(tagName(node)) || (role !== null && QUIET_ROLE.has(role))
}

function isRowLayout(node: Jsx): boolean {
  const open = opening(node)
  if (tagName(node) === "tr") return true
  if (open === null || !/^[a-z]/.test(tagName(node))) return false
  const classes = strings(open, "className").split(/\s+/)
  return (classes.includes("flex") || classes.includes("inline-flex")) && !classes.includes("flex-col")
}

/** Whether the quiet button `node` is the only control on its row and not in a quiet place. */
function aloneOnItsRow(node: Jsx): boolean {
  let cur: ts.Node = node
  let row: { parent: Jsx; others: ts.JsxChild[] } | null = null
  for (let up = holder(cur); up !== null; up = holder(cur)) {
    if (isQuietPlace(up.parent)) return false
    const others = meaningful(up.parent.children).filter(
      (c) => c !== up.child && !((ts.isJsxElement(c) || ts.isJsxSelfClosingElement(c)) && POPUP.test(tagName(c))),
    )
    if (row === null && others.length > 0) row = { parent: up.parent, others }
    cur = up.parent
  }
  if (row === null) return false
  if (!isRowLayout(row.parent)) return true
  return !row.others.some(hasControl)
}

/** Each quiet button with words that is the only control on its row, in `code`. */
export function loneQuietButtons(code: string): LoneQuiet[] {
  const file = ts.createSourceFile("x.tsx", code, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX)
  const out: LoneQuiet[] = []
  const visit = (n: ts.Node) => {
    if ((ts.isJsxElement(n) || ts.isJsxSelfClosingElement(n)) && drawsQuiet(n)) {
      const words = ts.isJsxElement(n) ? visibleWords(n.children) : ""
      if (words !== "" && aloneOnItsRow(n)) {
        out.push({ line: file.getLineAndCharacterOfPosition(n.getStart()).line + 1, words })
      }
    }
    n.forEachChild(visit)
  }
  visit(file)
  return out
}

/** Lone quiet buttons that stay for now, by file and words, each with its reason.
 * An entry that no longer matches fails, so a moved button takes its entry along. */
const ALLOWED: { file: string; words: string; reason: string }[] = [
  {
    file: "components/modal/Modal.tsx",
    words: "{back.label}",
    reason: "the modal's Back navigates, and a control that navigates may be quieter; the reason is written at the site",
  },
  {
    file: "components/StandaloneAgentDialog.tsx",
    words: "Use an existing folder or project…",
    reason: "not on the button family yet: it becomes a standard button",
  },
  {
    file: "components/CustomizeWebappDialog.tsx",
    words: "Edit agent providers…",
    reason: "not on the button family yet: it becomes a standard button",
  },
  {
    file: "components/CustomizeWebappDialog.tsx",
    words: "Open config.toml…",
    reason: "not on the button family yet: it becomes a standard button",
  },
]

describe("a quiet button with words is never alone on its row (guard)", () => {
  it("finds none in the shipped source but the allowed ones", () => {
    const found: string[] = []
    const used = new Set<number>()
    for (const path of sourceFilesUnder(srcDir)) {
      const file = relative(srcDir, path)
      for (const hit of loneQuietButtons(readFileSync(path, "utf8"))) {
        const allowed = ALLOWED.findIndex((a, i) => !used.has(i) && a.file === file && a.words === hit.words)
        if (allowed >= 0) used.add(allowed)
        else found.push(`${file}:${hit.line}: ${hit.words}`)
      }
    }
    expect(found, "draw an action alone on its row as a standard button (ActionButton purpose=\"standard\")").toEqual([])
    const unused = ALLOWED.filter((_, i) => !used.has(i)).map((a) => `${a.file}: ${a.words}`)
    expect(unused, "an allowed button that is no longer lone and quiet: remove its entry").toEqual([])
  })

  it("sees a lone quiet button however its row is written", () => {
    const sees = [
      // alone in a fragment of form fields, each on a row of its own
      `<><FormGroup label="Name">{(f) => <Input {...f} />}</FormGroup>
        <Button variant="ghost" onClick={go}><FolderOpen />Use an existing folder…</Button></>`,
      // a column: the button below the field is on a row of its own
      `<div className="flex flex-col gap-2"><Input /><Button variant="ghost">Browse…</Button></div>`,
      // a row whose only other thing is a sentence
      `<div className="flex items-center gap-2"><p>Couldn't refresh.</p><Button variant="ghost" size="sm">Retry</Button></div>`,
      // through wrappers, a condition and a tooltip
      `<div className="flex flex-col">{open && (<SimpleTooltip content="x"><span><Button variant="ghost">{label}</Button></span></SimpleTooltip>)}<p>x</p></div>`,
      // drawn by a trigger, with its popup beside it
      `<div className="flex flex-col"><Popover><PopoverTrigger render={<Button variant="ghost" />}>Last output</PopoverTrigger><PopoverContent /></Popover><p>x</p></div>`,
      // the family's own quiet purpose
      `<div><ActionButton purpose="quiet" icon={Bot}>Edit providers…</ActionButton><p>x</p></div>`,
    ]
    for (const src of sees) expect(loneQuietButtons(src), src).toHaveLength(1)
    expect(loneQuietButtons(`<>\n<p />\n<Button variant="ghost">Go</Button></>`)).toEqual([{ line: 3, words: "Go" }])
  })

  it("passes quiet buttons that sit with other controls, in quiet places, or carry no words", () => {
    const passes = [
      // beside a bordered button on one row
      `<div className="flex items-center gap-2"><Button variant="outline">Create</Button><Button variant="ghost">Cancel</Button></div>`,
      // beside a field on one row
      `<div className="flex gap-1"><div><Input /></div><Button variant="ghost">New folder</Button></div>`,
      // in a table row beside other buttons
      `<tr><td><Button variant="outline">Browse…</Button></td><td><Button variant="ghost">Edit…</Button></td></tr>`,
      // in a toolbar, a list, a tab strip
      `<div role="toolbar"><Button variant="ghost">Bold</Button><p>x</p></div>`,
      `<ul><li><Button variant="ghost">Project</Button></li><li>x</li></ul>`,
      `<TabsList><Button variant="ghost">Files</Button><p>x</p></TabsList>`,
      // icon-only, by its children or by the family's flag
      `<div><Button variant="ghost" aria-label="Close"><X /></Button><p>x</p></div>`,
      `<div><Button variant="ghost"><X /><span className="sr-only">Close</span></Button><p>x</p></div>`,
      `<div><ActionButton purpose="quiet" icon={X} iconOnly>Close</ActionButton><p>x</p></div>`,
      // not quiet
      `<div><Button variant="outline">Browse…</Button><p>x</p></div>`,
      `<div><ActionButton purpose="standard">Browse…</ActionButton><p>x</p></div>`,
      // all its component returns: its row is in another file
      `function NewFolder() { return <Button variant="ghost">New folder</Button> }`,
    ]
    for (const src of passes) expect(loneQuietButtons(src), src).toEqual([])
  })
})
