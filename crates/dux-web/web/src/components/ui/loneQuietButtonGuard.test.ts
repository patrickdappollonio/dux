// The old shared button's `ghost` look has no border or fill, so a screen still
// on it will move to `ActionButton`. Until then this guard pins every ghost
// button with words outside the shared primitives, so a screen's move removes
// its entry and a new ghost button fails.
//
// "With words" is read from the markup: a literal text child, or a `{…}` that
// could put text on screen. A button drawn by a trigger's `render` takes the
// trigger's children. Icon-only buttons are not listed.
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

function literal(open: ts.JsxOpeningLikeElement, name: string): string | null {
  const init = attr(open, name)?.initializer
  if (init === undefined) return null
  if (ts.isStringLiteral(init)) return init.text
  if (ts.isJsxExpression(init) && init.expression !== undefined && ts.isStringLiteralLike(init.expression)) {
    return init.expression.text
  }
  return null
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

function isGhost(open: ts.JsxOpeningLikeElement): boolean {
  return open.tagName.getText() === "Button" && literal(open, "variant") === "ghost"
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
  if (ts.isIdentifier(node) && node.text === "undefined") return ""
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

/** Every ghost `Button` with words in `code`, in source order. */
export function ghostButtonUses(code: string): GhostUse[] {
  const file = ts.createSourceFile("x.tsx", code, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX)
  const found: GhostUse[] = []
  const visit = (n: ts.Node) => {
    if ((ts.isJsxElement(n) || ts.isJsxSelfClosingElement(n)) && isGhost(opening(n))) {
      const own = ts.isJsxElement(n) ? visibleWords(n.children) : ""
      const host = own === "" ? renderHost(n) : null
      const words = own || (host === null ? "" : visibleWords(host.children))
      if (words !== "") {
        found.push({ line: file.getLineAndCharacterOfPosition(n.getStart()).line + 1, words })
      }
    }
    n.forEachChild(visit)
  }
  visit(file)
  return found
}

/** Ghost buttons that stay until their screen moves to the family, by file and
 * words, each with its reason. An entry that no longer matches fails, so a
 * moved button takes its entry along. */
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

  it("names the file and line of a new ghost button with words", () => {
    expect(
      ghostButtonUses(`<div>\n  <Button variant="ghost">Browse…</Button>\n</div>`),
    ).toEqual([{ line: 2, words: "Browse…" }])
  })
})
