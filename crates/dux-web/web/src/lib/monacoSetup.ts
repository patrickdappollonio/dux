// Self-hosted Monaco bootstrap (no CDN); deliberately omits `languages/features` language services
// so only the base editor worker ships and highlighting uses Monarch grammars (pinned by monacoSetup.test.ts).
import { loader } from "@monaco-editor/react"
import * as monaco from "monaco-editor/editor"
import "monaco-editor/features/register.all"
import "monaco-editor/languages/definitions/register.all"
import editorWorker from "monaco-editor/editor/editor.worker?worker"

import { inferredLanguageId } from "@/lib/editorLanguage"
import {
  DIFF_BODY_RULES,
  DIFF_HEADER_RULES,
  DIFF_TOKEN,
  type DiffRule,
} from "@/lib/diffGrammar"
import { holdNewModelsInLf } from "@/lib/monacoModelEol"
import { tokenHex } from "@/lib/tokenHex"

self.MonacoEnvironment = {
  getWorker: () => new editorWorker(),
}
loader.config({ monaco })
holdNewModelsInLf(monaco)

// Monaco ships no TOML grammar; register a minimal Monarch tokenizer for config.toml.
if (!monaco.languages.getLanguages().some((l) => l.id === "toml")) {
  monaco.languages.register({ id: "toml", extensions: [".toml"], aliases: ["TOML"] })
  const toml: monaco.languages.IMonarchLanguage = {
    tokenizer: {
      root: [
        [/#.*$/, "comment"],
        [/^\s*\[\[?[^\]]*\]\]?/, "type"],
        [/[A-Za-z0-9_.-]+(?=\s*=)/, "variable"],
        [/=/, "operator"],
        [/"""/, { token: "string", next: "@mlstring" }],
        [/"/, { token: "string", next: "@string" }],
        [/'[^']*'/, "string"],
        [/\b(?:true|false)\b/, "keyword"],
        [/[+-]?\d[\d_]*(?:\.\d+)?(?:[eE][+-]?\d+)?/, "number"],
      ],
      string: [
        [/[^"\\]+/, "string"],
        [/\\./, "string.escape"],
        [/"/, { token: "string", next: "@pop" }],
      ],
      mlstring: [
        [/"""/, { token: "string", next: "@pop" }],
        [/./, "string"],
      ],
    },
  }
  monaco.languages.setMonarchTokensProvider("toml", toml)
}

// Stock JSON highlighting only ships with Monaco's JSON language service; use a Monarch tokenizer instead.
if (!monaco.languages.getLanguages().some((l) => l.id === "json")) {
  monaco.languages.register({ id: "json", extensions: [".json"], aliases: ["JSON"] })
  const json: monaco.languages.IMonarchLanguage = {
    tokenizer: {
      root: [
        [/"(?:[^"\\]|\\.)*"(?=\s*:)/, "type"],
        [/"(?:[^"\\]|\\.)*"/, "string"],
        [/\b(?:true|false|null)\b/, "keyword"],
        [/-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?/, "number"],
        [/[{}[\],:]/, "delimiter"],
      ],
    },
  }
  monaco.languages.setMonarchTokensProvider("json", json)
}

// Monaco ships no diff grammar; rules live in `diffGrammar` so they are unit-testable without Monaco.
function monarchRules(rules: readonly DiffRule[]): [RegExp, unknown][] {
  return rules.map((rule) => [
    rule.pattern,
    rule.next ? { token: rule.token, next: `@${rule.next}` } : rule.token,
  ])
}

if (!monaco.languages.getLanguages().some((l) => l.id === "diff")) {
  monaco.languages.register({ id: "diff", extensions: [".diff", ".patch"], aliases: ["Diff"] })
  const diff = {
    tokenizer: {
      root: monarchRules(DIFF_HEADER_RULES),
      header: monarchRules(DIFF_HEADER_RULES),
      body: monarchRules(DIFF_BODY_RULES),
    },
  } as unknown as monaco.languages.IMonarchLanguage
  monaco.languages.setMonarchTokensProvider("diff", diff)
}

// Patch-viewer theme: vs-dark has no diff scopes, so CSS tokens are resolved to hex in `beforeMount`.
// Exported only as a props pair so callers cannot pass the theme name without defining it first.
const DIFF_THEME = "dux-diff"
function defineDiffTheme(): void {
  monaco.editor.defineTheme(DIFF_THEME, {
    base: "vs-dark",
    inherit: true,
    rules: [
      { token: DIFF_TOKEN.inserted, foreground: tokenHex("--dux-added", "00C950") },
      { token: DIFF_TOKEN.deleted, foreground: tokenHex("--dux-deleted", "FB2C36") },
      { token: DIFF_TOKEN.header, foreground: "9CA3AF", fontStyle: "bold" },
      { token: DIFF_TOKEN.hunk, foreground: "38BDF8" },
    ],
    colors: {},
  })
}
export const DIFF_THEME_PROPS = {
  theme: DIFF_THEME,
  beforeMount: defineDiffTheme,
} as const

// Diff-editor theme: uses translucent (0x33 alpha, matching Monaco defaults) added/deleted
// token shading so syntax highlighting shows through; exported as a props pair like `DIFF_THEME_PROPS`.
const DIFF_EDITOR_THEME = "dux-diff-editor"
const DIFF_EDITOR_ALPHA = "33"
function defineDiffEditorTheme(): void {
  const added = tokenHex("--dux-added", "00C950") + DIFF_EDITOR_ALPHA
  const deleted = tokenHex("--dux-deleted", "FB2C36") + DIFF_EDITOR_ALPHA
  monaco.editor.defineTheme(DIFF_EDITOR_THEME, {
    base: "vs-dark",
    inherit: true,
    rules: [],
    colors: {
      "diffEditor.insertedLineBackground": `#${added}`,
      "diffEditor.insertedTextBackground": `#${added}`,
      "diffEditor.removedLineBackground": `#${deleted}`,
      "diffEditor.removedTextBackground": `#${deleted}`,
    },
  })
}
export const DIFF_EDITOR_THEME_PROPS = {
  theme: DIFF_EDITOR_THEME,
  beforeMount: defineDiffEditorTheme,
} as const

export { monaco }

// Resolves the Monaco language id explicitly (e.g. for DiffViewer to avoid path-keyed model collisions with Editor).
export function monacoLanguageForPath(path: string): string | undefined {
  return inferredLanguageId(path, monaco.languages.getLanguages())
}
