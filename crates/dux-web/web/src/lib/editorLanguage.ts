// Language picker and URI-inference helpers. Pure (no Monaco import): callers
// pass the language registry so this module runs under vitest.

import { extensionForPath, fileNameForPath } from "@/lib/pathExt"

/// One entry in Monaco's language registry, narrowed to the fields dux reads.
/// Structurally satisfied by monaco's own `ILanguageExtensionPoint`.
export interface RegisteredLanguage {
  id: string
  aliases?: readonly string[] | null
  extensions?: readonly string[] | null
  filenames?: readonly string[] | null
}

export interface LanguageChoice {
  id: string
  label: string
  aliases: readonly string[]
  extensions: readonly string[]
}

// Sentence case to match the trigger's no-language state; Monaco's own alias is "Plain Text".
export const PLAIN_TEXT_ID = "plaintext"
export const PLAIN_TEXT_LABEL = "Plain text"

export function languageLabel(lang: RegisteredLanguage): string {
  if (lang.id === PLAIN_TEXT_ID) return PLAIN_TEXT_LABEL
  const alias = lang.aliases?.find((a) => a.trim() !== "")
  return alias ?? lang.id
}

export function languagePickerEntries(
  langs: readonly RegisteredLanguage[],
): LanguageChoice[] {
  return langs
    .map((lang) => ({
      id: lang.id,
      label: languageLabel(lang),
      aliases: lang.aliases ?? [],
      extensions: lang.extensions ?? [],
    }))
    .sort(
      (a, b) =>
        a.label.localeCompare(b.label, undefined, {
          sensitivity: "base",
          numeric: true,
        }) || a.id.localeCompare(b.id),
    )
}

export function matchLanguageChoices(
  choices: readonly LanguageChoice[],
  query: string,
): LanguageChoice[] {
  const q = query.trim().toLowerCase()
  if (q === "") return [...choices]
  const bare = q.replace(/^\.+/, "")
  const ranked: LanguageChoice[][] = [[], [], []]
  for (const choice of choices) {
    let best = Infinity
    const consider = (name: string, needle: string): void => {
      if (needle === "") return
      const n = name.toLowerCase()
      if (n === needle) best = Math.min(best, 0)
      else if (n.startsWith(needle)) best = Math.min(best, 1)
      else if (n.includes(needle)) best = Math.min(best, 2)
    }
    consider(choice.label, q)
    for (const alias of choice.aliases) consider(alias, q)
    for (const ext of choice.extensions) consider(ext.replace(/^\.+/, ""), bare)
    if (best !== Infinity) ranked[best].push(choice)
  }
  return ranked.flat()
}

export function inferredLanguageId(
  path: string,
  langs: readonly RegisteredLanguage[],
): string | undefined {
  const ext = extensionForPath(path)
  const file = fileNameForPath(path)
  for (const lang of langs) {
    if (ext && lang.extensions?.some((e) => e.toLowerCase() === ext)) {
      return lang.id
    }
    if (lang.filenames?.some((f) => f.toLowerCase() === file)) {
      return lang.id
    }
  }
  return undefined
}

// Returns `undefined` when unoverridden so Monaco's `language` prop infers
// from the URI rather than freezing a pre-registration registry snapshot.
export function languageOverrideFor(
  overrides: ReadonlyMap<string, string>,
  path: string | null,
): string | undefined {
  if (path === null) return undefined
  return overrides.get(path)
}

export function effectiveLanguageLabel(
  overrides: ReadonlyMap<string, string>,
  path: string | null,
  langs: readonly RegisteredLanguage[],
): string {
  const id =
    languageOverrideFor(overrides, path) ??
    (path === null ? undefined : inferredLanguageId(path, langs))
  if (id === undefined) return PLAIN_TEXT_LABEL
  const lang = langs.find((l) => l.id === id)
  // Show unknown ids verbatim rather than reverting the trigger to plain text.
  return lang === undefined ? id : languageLabel(lang)
}

// Workaround for @monaco-editor/react 4.7.0 skipping setModelLanguage when `language`
// clears to undefined; only same-path clears need this (path swaps let Monaco infer).
export function autoRevertLanguageId(
  prev: { language?: string; path: string },
  next: { language?: string; path: string },
  langs: readonly RegisteredLanguage[],
): string | null {
  if (prev.path !== next.path) return null
  if (prev.language === undefined || next.language !== undefined) return null
  return inferredLanguageId(next.path, langs) ?? PLAIN_TEXT_ID
}

export function retargetLanguageOverrides(
  overrides: ReadonlyMap<string, string>,
  from: string,
  to: string,
): Map<string, string> {
  const next = new Map<string, string>()
  for (const [path, id] of overrides) {
    if (path === from) next.set(to, id)
    else if (path.startsWith(`${from}/`)) next.set(to + path.slice(from.length), id)
    else next.set(path, id)
  }
  return next
}

// Returns the same Map reference when nothing is pruned so React setState bails out.
export function pruneLanguageOverrides(
  overrides: Map<string, string>,
  openPaths: ReadonlySet<string>,
): Map<string, string> {
  let stale = false
  for (const path of overrides.keys()) {
    if (!openPaths.has(path)) {
      stale = true
      break
    }
  }
  if (!stale) return overrides
  const next = new Map<string, string>()
  for (const [path, id] of overrides) {
    if (openPaths.has(path)) next.set(path, id)
  }
  return next
}

export function withLanguageOverride(
  overrides: ReadonlyMap<string, string>,
  path: string,
  id: string | null,
): Map<string, string> {
  const next = new Map(overrides)
  if (id === null) next.delete(path)
  else next.set(path, id)
  return next
}
