// Maps file paths to tree icon kinds (rendered by `FileTreeIcon`, distinct from git status).

import { mediaKindForPath } from "@/lib/mediaKinds"
import { extensionForPath, fileNameForPath } from "@/lib/pathExt"

export type FileIconKind =
  | "folder"
  | "folder-open"
  | "folder-empty"
  | "code"
  | "image"
  | "video"
  | "audio"
  | "config"
  | "markdown"
  | "text"
  | "lock"
  | "binary"
  | "file" // generic fallback

export function dirIconKind(opts: { open: boolean; empty: boolean }): FileIconKind {
  if (opts.empty) return "folder-empty"
  return opts.open ? "folder-open" : "folder"
}

const CODE_EXTENSIONS = new Set([
  ".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs",
  ".rs", ".go", ".py", ".rb", ".java", ".kt",
  ".c", ".h", ".cpp", ".cc", ".cs", ".php", ".swift",
  ".scala", ".sh", ".bash", ".zsh", ".lua", ".sql", ".vue", ".svelte",
])

const IMAGE_EXTENSIONS = new Set([
  ".png", ".jpg", ".jpeg", ".gif", ".svg", ".webp", ".ico", ".bmp", ".avif",
])

const CONFIG_EXTENSIONS = new Set([
  ".json", ".toml", ".yaml", ".yml", ".ini", ".env", ".conf", ".cfg", ".properties",
])
const CONFIG_FILENAMES = new Set([
  "dockerfile", "makefile", ".gitignore", ".editorconfig",
])

const MARKDOWN_EXTENSIONS = new Set([".md", ".mdx", ".markdown"])

const TEXT_EXTENSIONS = new Set([".txt", ".rst", ".log"])

const LOCK_FILENAMES = new Set([
  "package-lock.json", "yarn.lock", "pnpm-lock.yaml", "cargo.lock", "go.sum",
])

const BINARY_EXTENSIONS = new Set([
  ".bin", ".exe", ".dll", ".so", ".dylib", ".o", ".a", ".wasm",
  ".zip", ".tar", ".gz", ".pdf", ".woff", ".woff2", ".ttf",
])

// Lockfiles match before extensions so *.lock and known lockfile names (e.g. package-lock.json) win.
export function fileIconKind(path: string): FileIconKind {
  const name = fileNameForPath(path)
  const ext = extensionForPath(path)

  if (name.endsWith(".lock") || LOCK_FILENAMES.has(name)) return "lock"
  if (CONFIG_FILENAMES.has(name)) return "config"
  if (CODE_EXTENSIONS.has(ext)) return "code"
  if (IMAGE_EXTENSIONS.has(ext)) return "image"
  const media = mediaKindForPath(path)
  if (media !== null) return media
  if (CONFIG_EXTENSIONS.has(ext)) return "config"
  if (MARKDOWN_EXTENSIONS.has(ext)) return "markdown"
  if (TEXT_EXTENSIONS.has(ext)) return "text"
  if (BINARY_EXTENSIONS.has(ext)) return "binary"
  return "file"
}
