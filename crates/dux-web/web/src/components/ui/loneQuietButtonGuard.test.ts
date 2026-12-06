// Pins every old ghost Button with words outside the shared primitives, so a
// screen's move to ActionButton removes its entry and a new ghost button fails.
// It follows a literal, a ternary or a same-file map, but not a prop, a call,
// a spread or an imported map; a `{icon}` child is read as an icon, not words.
import { readFileSync } from "node:fs"
import { relative } from "node:path"
import { fileURLToPath } from "node:url"
import ts from "typescript"
import { describe, expect, it } from "vitest"

import { sourceFilesUnder } from "@/test/sourceFiles"

const srcDir = fileURLToPath(new URL("../../", import.meta.url))
const SHARED = "components/ui/"

export interface GhostUse {
  line: number
  words: string
}

function opening(node: ts.JsxElement | ts.JsxSelfClosingElement): ts.JsxOpeningLikeElement {
  return ts.isJsxElement(node) ? node.openingElement : node
}

function attr(open: ts.JsxOpeningLikeElement, name: string): ts.JsxAttribute | undefined {
  return open.attributes.properties.find(
    (p): p is ts.JsxAttribute => ts.isJsxAttribute(p) && p.name.getText() === name,
  )
}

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

function unwrap(node: ts.Expression): ts.Expression {
  let current = node
  while (
    ts.isParenthesizedExpression(current) ||
    ts.isAsExpression(current) ||
    ts.isSatisfiesExpression(current) ||
    ts.isTypeAssertionExpression(current) ||
    ts.isNonNullExpression(current)
  ) {
    current = current.expression
  }
  return current
}

function union(a: Set<string>, b: Set<string>): Set<string> {
  const out = new Set(a)
  for (const value of b) out.add(value)
  return out
}

/** Same-file `const` initializers by name, which is what lets the check follow a
 * variant or a Notice look chosen through a variable or a map. */
function constInitializers(file: ts.SourceFile): Map<string, ts.Expression> {
  const found = new Map<string, ts.Expression>()
  const visit = (n: ts.Node) => {
    if (ts.isVariableDeclaration(n) && ts.isIdentifier(n.name) && n.initializer !== undefined) {
      found.set(n.name.text, n.initializer)
    }
    n.forEachChild(visit)
  }
  visit(file)
  return found
}

/** The string values an initializer can take, following same-file consts, a
 * ternary and a const object or array's values; empty when it cannot be known. */
function valuesOf(
  node: ts.Expression | undefined,
  consts: Map<string, ts.Expression>,
  seen: Set<string> = new Set(),
): Set<string> {
  if (node === undefined) return new Set()
  const current = unwrap(node)
  if (ts.isStringLiteralLike(current)) return new Set([current.text])
  if (ts.isConditionalExpression(current)) {
    return union(valuesOf(current.whenTrue, consts, new Set(seen)), valuesOf(current.whenFalse, consts, new Set(seen)))
  }
  if (ts.isBinaryExpression(current)) {
    const operator = current.operatorToken.kind
    if (
      operator === ts.SyntaxKind.AmpersandAmpersandToken ||
      operator === ts.SyntaxKind.BarBarToken ||
      operator === ts.SyntaxKind.QuestionQuestionToken
    ) {
      return union(valuesOf(current.left, consts, new Set(seen)), valuesOf(current.right, consts, new Set(seen)))
    }
    return new Set()
  }
  if (ts.isIdentifier(current)) {
    const init = consts.get(current.text)
    if (init === undefined || seen.has(current.text)) return new Set()
    const next = new Set(seen)
    next.add(current.text)
    return valuesOf(init, consts, next)
  }
  if (ts.isElementAccessExpression(current)) return valuesOf(current.expression, consts, new Set(seen))
  if (ts.isPropertyAccessExpression(current) && ts.isIdentifier(current.expression)) {
    const init = consts.get(current.expression.text)
    if (init !== undefined) {
      const object = unwrap(init)
      if (ts.isObjectLiteralExpression(object)) {
        const property = object.properties.find(
          (p): p is ts.PropertyAssignment =>
            ts.isPropertyAssignment(p) && propertyName(p.name) === current.name.text,
        )
        if (property !== undefined) return valuesOf(property.initializer, consts, seen)
      }
    }
    return new Set()
  }
  if (ts.isObjectLiteralExpression(current)) {
    let out = new Set<string>()
    for (const element of current.properties) {
      if (ts.isPropertyAssignment(element)) out = union(out, valuesOf(element.initializer, consts, new Set(seen)))
      else if (ts.isShorthandPropertyAssignment(element)) out = union(out, valuesOf(element.name, consts, new Set(seen)))
      else if (ts.isSpreadAssignment(element)) out = union(out, valuesOf(element.expression, consts, new Set(seen)))
    }
    return out
  }
  if (ts.isArrayLiteralExpression(current)) {
    let out = new Set<string>()
    for (const element of current.elements) {
      if (!ts.isSpreadElement(element)) out = union(out, valuesOf(element, consts, new Set(seen)))
    }
    return out
  }
  return new Set()
}

function propertyName(name: ts.PropertyName): string {
  if (ts.isIdentifier(name) || ts.isStringLiteralLike(name)) return name.text
  return name.getText()
}

function initializerWords(init: ts.Expression | undefined): string {
  return init === undefined ? "" : expressionText(init).replace(/\s+/g, " ").trim()
}

function propertyInitializer(object: ts.ObjectLiteralExpression, name: string): ts.Expression | undefined {
  for (const p of object.properties) {
    if (ts.isPropertyAssignment(p) && propertyName(p.name) === name) return p.initializer
    if (ts.isShorthandPropertyAssignment(p) && propertyName(p.name) === name) return p.name
  }
  return undefined
}

function hasProperty(object: ts.ObjectLiteralExpression, name: string): boolean {
  return object.properties.some(
    (p) =>
      (ts.isPropertyAssignment(p) || ts.isShorthandPropertyAssignment(p)) && propertyName(p.name) === name,
  )
}

function attrValues(
  open: ts.JsxOpeningLikeElement,
  name: string,
  consts: Map<string, ts.Expression>,
): Set<string> {
  const init = attr(open, name)?.initializer
  if (init === undefined) return new Set()
  if (ts.isStringLiteral(init)) return new Set([init.text])
  if (ts.isJsxExpression(init)) return valuesOf(init.expression, consts)
  return new Set()
}

function isGhost(open: ts.JsxOpeningLikeElement, consts: Map<string, ts.Expression>): boolean {
  return open.tagName.getText() === "Button" && attrValues(open, "variant", consts).has("ghost")
}

function isSrOnly(open: ts.JsxOpeningLikeElement): boolean {
  return /(?:^|\s)sr-only(?:\s|$)/.test(strings(open, "className"))
}

function meaningful(children: readonly ts.JsxChild[]): ts.JsxChild[] {
  return children.filter(
    (c) => !(ts.isJsxText(c) && c.containsOnlyTriviaWhiteSpaces) && !(ts.isJsxExpression(c) && c.expression === undefined),
  )
}

/** The words a person can see in children, with a `{…}` kept as text. */
function visibleWords(children: readonly ts.JsxChild[]): string {
  return meaningful(children).map(childText).join(" ").replace(/\s+/g, " ").trim()
}

function childText(child: ts.Node): string {
  if (ts.isJsxText(child)) return child.text
  if (ts.isJsxExpression(child)) return child.expression === undefined ? "" : expressionText(child.expression)
  if (ts.isJsxElement(child)) return isSrOnly(child.openingElement) ? "" : visibleWords(child.children)
  if (ts.isJsxFragment(child)) return visibleWords(child.children)
  return ""
}

function expressionText(node: ts.Node): string {
  if (ts.isParenthesizedExpression(node)) return expressionText(node.expression)
  if (ts.isStringLiteralLike(node)) return node.text
  if (node.kind === ts.SyntaxKind.NullKeyword) return ""
  if (ts.isIdentifier(node) && (node.text === "undefined" || node.text === "icon" || node.text === "Icon")) return ""
  if (ts.isConditionalExpression(node)) return `${expressionText(node.whenTrue)} ${expressionText(node.whenFalse)}`.trim()
  if (ts.isBinaryExpression(node)) {
    const operator = node.operatorToken.kind
    if (
      operator === ts.SyntaxKind.AmpersandAmpersandToken ||
      operator === ts.SyntaxKind.BarBarToken ||
      operator === ts.SyntaxKind.QuestionQuestionToken
    ) {
      return expressionText(node.right)
    }
    return `{${node.getText()}}`
  }
  if (ts.isJsxElement(node) || ts.isJsxSelfClosingElement(node) || ts.isJsxFragment(node)) return childText(node)
  return `{${node.getText()}}`
}

/** The element whose children a trigger hands to the button it draws. */
function renderHost(node: ts.Node): ts.JsxElement | null {
  const expression = node.parent
  if (!ts.isJsxExpression(expression)) return null
  const attribute = expression.parent
  if (!ts.isJsxAttribute(attribute) || attribute.name.getText() !== "render") return null
  const opening = attribute.parent.parent
  if (!ts.isJsxOpeningElement(opening)) return null
  const element = opening.parent
  return ts.isJsxElement(element) ? element : null
}

/** Every borderless `Button` use with words in `code`, in source order: a ghost
 * variant, literal or chosen, and a `Notice` action whose quiet look draws one. */
export function ghostButtonUses(code: string): GhostUse[] {
  const file = ts.createSourceFile("x.tsx", code, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX)
  const consts = constInitializers(file)
  const found: GhostUse[] = []
  const visit = (n: ts.Node) => {
    if ((ts.isJsxElement(n) || ts.isJsxSelfClosingElement(n)) && isGhost(opening(n), consts)) {
      const own = ts.isJsxElement(n) ? visibleWords(n.children) : ""
      const host = own === "" ? renderHost(n) : null
      const words = own || (host === null ? "" : visibleWords(host.children))
      if (words !== "") {
        found.push({ line: file.getLineAndCharacterOfPosition(n.getStart()).line + 1, words })
      }
    }
    if (ts.isObjectLiteralExpression(n)) {
      const look = propertyInitializer(n, "look")
      const label = propertyInitializer(n, "label")
      if (
        look !== undefined &&
        label !== undefined &&
        hasProperty(n, "onSelect") &&
        valuesOf(look, consts).has("quiet")
      ) {
        const words = initializerWords(label)
        if (words !== "") {
          found.push({ line: file.getLineAndCharacterOfPosition(n.getStart()).line + 1, words })
        }
      }
    }
    n.forEachChild(visit)
  }
  visit(file)
  return found
}

/** The ghost buttons that stay until their screen moves, by file and words, with
 * the reason each is still here; an entry that no longer matches fails. */
const ALLOWED: { file: string; words: string; reason: string }[] = [
  {
    file: "components/StandaloneAgentDialog.tsx",
    words: "Use an existing folder or project…",
    reason: "alone under the dialog's form; it becomes a standard ActionButton",
  },
  {
    file: "components/AddProjectDialog.tsx",
    words: "New folder",
    reason: "beside the path field; it becomes a quiet ActionButton in that control strip",
  },
  {
    file: "components/AddProjectDialog.tsx",
    words: "Cancel",
    reason: "beside Create; it becomes a quiet ActionButton in that control strip",
  },
  {
    file: "components/CustomizeWebappDialog.tsx",
    words: "Edit agent providers…",
    reason: "a row in the Preferences rail; it becomes a quiet ActionButton in that list",
  },
  {
    file: "components/CustomizeWebappDialog.tsx",
    words: "Open config.toml…",
    reason: "a row in the Preferences rail; it becomes a quiet ActionButton in that list",
  },
  {
    file: "components/EditorStatusBar.tsx",
    words: "{plan.encoding}",
    reason: "a control in the editor's status strip; it becomes a quiet ActionButton",
  },
  {
    file: "components/EditorStatusBar.tsx",
    words: "{languageLabel}",
    reason: "a control in the editor's status strip; it becomes a quiet ActionButton",
  },
  {
    file: "components/EditorStatusBar.tsx",
    words: "Open local editor",
    reason: "a control in the editor's status strip; it becomes a quiet ActionButton",
  },
  {
    file: "components/StoppedAgentParts.tsx",
    words: "Last output",
    reason: "beside Start in the stopped-agent band; it becomes a quiet ActionButton",
  },
  {
    file: "components/modal/Modal.tsx",
    words: "{back.label}",
    reason: "the modal's Back navigates, so it may be quieter; it becomes a quiet ActionButton",
  },
  {
    file: "components/PaneActionCluster.tsx",
    words: "{summary.count}",
    reason: "the changed-files count is data beside an icon; it becomes a quiet ActionButton",
  },
  {
    file: "components/PaneActionCluster.tsx",
    words: "{shown.count}",
    reason: "the part switch's terminal count is data beside an icon; it becomes a quiet ActionButton",
  },
  {
    file: "components/MacroPopover.tsx",
    words: "{children}",
    reason: "icon-only in use, with the caller's child as the icon; it becomes an icon-only ActionButton",
  },
  {
    file: "components/Notice.tsx",
    words: "{a.label}",
    reason: "the shared notice's action renderer; its quiet look maps to ghost, and the words come from each action's label",
  },
  {
    file: "components/FileDiskBanner.tsx",
    words: "Keep it open Keep mine",
    reason: "the file disk strip's quiet dismiss; it becomes a quiet ActionButton in that notice",
  },
  {
    file: "components/ProvidersDialog.tsx",
    words: "Set edits aside",
    reason: "the driven-refusal notice's quiet action; it becomes a quiet ActionButton in that notice",
  },
]

describe("every old ghost button with words is pinned until its screen moves to the family", () => {
  it("finds none in the shipped source but the allowed ones", () => {
    const found: string[] = []
    const used = new Set<number>()
    for (const path of sourceFilesUnder(srcDir)) {
      const file = relative(srcDir, path)
      if (file.startsWith(SHARED)) continue
      for (const hit of ghostButtonUses(readFileSync(path, "utf8"))) {
        const allowed = ALLOWED.findIndex((a, i) => !used.has(i) && a.file === file && a.words === hit.words)
        if (allowed >= 0) used.add(allowed)
        else found.push(`${file}:${hit.line}: ${hit.words}`)
      }
    }
    expect(found, "move the button to ActionButton or add an allow-list entry with its reason").toEqual([])
    const unused = ALLOWED.filter((_, i) => !used.has(i)).map((a) => `${a.file}: ${a.words}`)
    expect(unused, "an allowed button is gone: remove its entry").toEqual([])
  })

  it("reads words in text, expressions and a trigger's render, and skips icon-only buttons", () => {
    const seen = [
      `<div><Button variant="ghost">Cancel</Button></div>`,
      `<div><Button variant="ghost">{label}</Button></div>`,
      `<div><Button variant="ghost"><FolderOpen />New folder</Button></div>`,
      `<div><PopoverTrigger render={<Button variant="ghost" />}>Last output</PopoverTrigger></div>`,
      `<div><Button variant="ghost"><span className="sr-only">Close</span></Button></div>`,
      `<div><Button variant="ghost" aria-label="Close"><X /></Button></div>`,
      `<div><Button variant="ghost">{folded ? <PanelTopOpen /> : <PanelTopClose />}</Button></div>`,
      `<div><Button variant="outline">Save</Button></div>`,
      `<div><Button>Save</Button></div>`,
    ]
    const counts = seen.map((src) => ghostButtonUses(src).length)
    expect(counts).toEqual([1, 1, 1, 1, 0, 0, 0, 0, 0])
  })

  it("follows a look chosen by a variable, a ternary or a same-file map", () => {
    const source = `
const V = "ghost"
const LOOK = { quiet: "ghost", plain: "outline" } as const
const kind = "quiet"
export function X() {
  return <>
    <Button variant={kind === "quiet" ? "ghost" : "outline"}>Cancel</Button>
    <Button variant={V}>Cancel</Button>
    <Button variant={LOOK[kind]}>Cancel</Button>
  </>
}
`
    expect(ghostButtonUses(source).map((use) => use.words)).toEqual(["Cancel", "Cancel", "Cancel"])
  })

  it("sees a Notice action whose quiet look draws the borderless button", () => {
    const source = `
const actions = [{ label: deleted ? "Keep it open" : "Keep mine", look: "quiet", onSelect }]
export function X() {
  return <Notice actions={actions} />
}
`
    expect(ghostButtonUses(source)).toEqual([{ line: 2, words: "Keep it open Keep mine" }])
  })

  it("follows a Notice look chosen through a map too", () => {
    const source = `
const LOOK = { quiet: "quiet", plain: "default" } as const
const kind = "quiet"
export function X() {
  return <Notice actions={[{ label: "Keep mine", look: LOOK[kind], onSelect }]} />
}
`
    expect(ghostButtonUses(source).map((use) => use.words)).toEqual(["Keep mine"])
  })

  it("names the file and line of a new ghost button with words", () => {
    expect(
      ghostButtonUses(`<div>\n  <Button variant="ghost">Browse…</Button>\n</div>`),
    ).toEqual([{ line: 2, words: "Browse…" }])
  })
})
