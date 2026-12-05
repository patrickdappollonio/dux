// Shared by the guards that read the web UI's own source: which files they read
// and the source with its comments taken out. Reading text, not the program.

// App typecheck has no Node types, so `node:fs` is loaded via an opaque variable
// and typed minimally here (only tests import this module).
interface FileSystem {
  readdirSync(dir: string, options: { withFileTypes: true }): { name: string; isDirectory(): boolean }[]
  readdirSync(dir: string): string[]
  statSync(path: string): { isDirectory(): boolean }
}
const NODE_FS = "node:fs"
const { readdirSync, statSync } = (await import(/* @vite-ignore */ NODE_FS)) as FileSystem

const join = (dir: string, name: string) => `${dir.replace(/\/+$/, "")}/${name}`

export function filesUnder(dir: string): string[] {
  return readdirSync(dir).flatMap((entry) => {
    const path = join(dir, entry)
    return statSync(path).isDirectory() ? filesUnder(path) : [path]
  })
}

/** Shipped `.ts`/`.tsx` files under `dir` (skips tests, `.d.ts`, `node_modules`, and `skipFolders`). */
export function sourceFilesUnder(dir: string, skipFolders: readonly string[] = []): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((e) => {
    const p = join(dir, e.name)
    if (e.isDirectory()) {
      return e.name === "node_modules" || skipFolders.includes(e.name) ? [] : sourceFilesUnder(p, skipFolders)
    }
    return /\.tsx?$/.test(e.name) && !/\.test\.|\.d\.ts$/.test(e.name) ? [p] : []
  })
}

/** Blanks comments to spaces (preserving lines/columns); handles strings and
 * unclosed JSX apostrophes, but treats regex literals as code (so `//` inside one can mask a line). */
export function withoutComments(source: string): string {
  let out = ""
  let i = 0
  let quote: string | null = null
  while (i < source.length) {
    const c = source[i]
    const next = source[i + 1]
    if (quote !== null) {
      out += c
      if (c === "\\" && next !== undefined && next !== "\n") {
        out += next
        i += 2
        continue
      }
      if (c === quote || (c === "\n" && quote !== "`")) quote = null
      i++
    } else if (c === "/" && next === "/") {
      while (i < source.length && source[i] !== "\n") {
        out += " "
        i++
      }
    } else if (c === "/" && next === "*") {
      const end = source.indexOf("*/", i + 2)
      const stop = end === -1 ? source.length : end + 2
      out += source.slice(i, stop).replace(/[^\n]/g, " ")
      i = stop
    } else {
      if (c === '"' || c === "'" || c === "`") quote = c
      out += c
      i++
    }
  }
  return out
}

/** Replaces each comment with a single space (does not preserve lines/columns);
 * treats every quote including backticks as single-line, so multiline templates misparse past line 1. */
export function withoutCommentsLineStrings(source: string): string {
  return source.replace(
    /(["'`])(?:\\.|(?!\1)[^\\\n])*\1|\/\*[\s\S]*?\*\/|\/\/[^\n]*/g,
    (m) => (m.startsWith("/") ? " " : m),
  )
}
