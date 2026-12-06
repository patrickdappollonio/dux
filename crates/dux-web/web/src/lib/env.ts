// Shared KEY=VALUE parse/serialize helpers for global and per-project env editors.

export function envToText(env: Record<string, string>): string {
  return Object.entries(env)
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([k, v]) => `${k}=${v}`)
    .join("\n")
}

// Returns null for non-variable lines (comments or missing KEY=) so callers can flag them.
function parseLine(raw: string): [string, string] | "blank" | null {
  const line = raw.trim()
  if (line === "") return "blank"
  if (line.startsWith("#")) return null
  const eq = line.indexOf("=")
  if (eq <= 0) return null
  return [line.slice(0, eq).trim(), line.slice(eq + 1)]
}

export function parseEnv(text: string): Record<string, string> {
  const env: Record<string, string> = {}
  for (const raw of text.split("\n")) {
    const parsed = parseLine(raw)
    if (Array.isArray(parsed)) env[parsed[0]] = parsed[1]
  }
  return env
}

/** What turns `before` into `after`: each variable added or changed, with its value, and each removed, with `null`. */
export function envChanges(
  before: Record<string, string>,
  after: Record<string, string>,
): Record<string, string | null> {
  const changes: Record<string, string | null> = {}
  for (const key of new Set([...Object.keys(before), ...Object.keys(after)])) {
    if (before[key] !== after[key]) changes[key] = Object.hasOwn(after, key) ? after[key] : null
  }
  return changes
}

/** What an environment field's text comes to against the table it edits. */
export interface EnvEdit {
  /** The table the text comes to. */
  env: Record<string, string>
  /** The variables the text adds, changes (with their values) or removes (`null`) against the table it edits. */
  changes: Record<string, string | null>
  /** The variables Save would add, remove or change. */
  changed: number
  /** The 1-based numbers of the lines Save leaves out. */
  leftOut: number[]
  /** Count of changes closing would lose; at least 1 whenever text differs from opened. */
  edits: number
}

export function envEdit(
  saved: Record<string, string>,
  opened: string,
  text: string,
): EnvEdit {
  const env = parseEnv(text)
  const leftOut: number[] = []
  text.split("\n").forEach((raw, i) => {
    if (parseLine(raw) === null) leftOut.push(i + 1)
  })
  // A line's trailing spaces and tabs do not reach its value, so a saved value
  // ending in them is compared as its untouched line reads, not as a change.
  const shown = Object.fromEntries(Object.entries(saved).map(([k, v]) => [k, v.trimEnd()]))
  const changes = envChanges(shown, env)
  const changed = Object.keys(changes).length
  const edits = changed + leftOut.length
  return { env, changes, changed, leftOut, edits: edits === 0 && text !== opened ? 1 : edits }
}

export function envLeftOutNote(leftOut: readonly number[]): string | null {
  if (leftOut.length === 0) return null
  if (leftOut.length === 1) return `Line ${leftOut[0]} is not KEY=VALUE, so Save leaves it out.`
  const head = leftOut.slice(0, -1).join(", ")
  return `Lines ${head} and ${leftOut[leftOut.length - 1]} are not KEY=VALUE, so Save leaves them out.`
}
