// Shell-style splitting and joining for the provider editor's single-line
// argument fields, plus the command's file name for icon lookup.

export type SplitArgLineResult =
  | { ok: true; args: string[] }
  | { ok: false; quote: "'" | '"' | "\\" }

/**
 * Split one line of command arguments using POSIX-style quoting: whitespace
 * separates tokens outside quotes; single quotes take every character
 * literally; double quotes keep spaces and apostrophes and unescape `\"` and
 * `\\`; a backslash outside quotes escapes the next character.
 */
export function splitArgLine(line: string): SplitArgLineResult {
  const args: string[] = []
  let current = ""
  let hasToken = false
  let mode: "none" | "'" | '"' = "none"

  for (let i = 0; i < line.length; i++) {
    const ch = line[i]

    if (mode === "'") {
      if (ch === "'") mode = "none"
      else current += ch
      continue
    }

    if (mode === '"') {
      if (ch === '"') {
        mode = "none"
      } else if (ch === "\\") {
        if (i + 1 >= line.length) return { ok: false, quote: '"' }
        const next = line[i + 1]
        if (next === '"' || next === "\\") {
          current += next
          i++
        } else {
          current += ch
        }
      } else {
        current += ch
      }
      continue
    }

    if (ch === " " || ch === "\t" || ch === "\r" || ch === "\n") {
      if (hasToken) {
        args.push(current)
        current = ""
        hasToken = false
      }
      continue
    }

    if (ch === "'" || ch === '"') {
      mode = ch
      hasToken = true
      continue
    }

    if (ch === "\\") {
      if (i + 1 >= line.length) return { ok: false, quote: "\\" }
      current += line[++i]
      hasToken = true
      continue
    }

    current += ch
    hasToken = true
  }

  if (mode !== "none") return { ok: false, quote: mode }
  if (hasToken) args.push(current)
  return { ok: true, args }
}

const NEEDS_QUOTING = /[\s"'\\]/

function formatOneArg(arg: string): string {
  if (arg === "") return '""'
  if (!NEEDS_QUOTING.test(arg)) return arg
  if (arg.includes('"') && !arg.includes("'") && !arg.includes("\n")) {
    return `'${arg}'`
  }
  const escaped = arg.replace(/\\/g, "\\\\").replace(/"/g, '\\"')
  return `"${escaped}"`
}

/** Join saved argument strings into a single line that round-trips through `splitArgLine`. */
export function formatArgLine(args: readonly string[]): string {
  return args.map(formatOneArg).join(" ")
}

/**
 * The file name component of a configured command (matching Rust's
 * `Path::file_name` on Unix), or `undefined` when empty or a bare root/`..`.
 */
export function commandFileName(command: string): string | undefined {
  const trimmed = command.trim()
  if (trimmed === "") return undefined
  const segments = trimmed.split("/").filter((s) => s !== "" && s !== ".")
  const last = segments.at(-1)
  if (last === undefined || last === "..") return undefined
  return last
}
