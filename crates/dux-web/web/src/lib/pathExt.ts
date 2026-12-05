// Split out of `monacoSetup` so language-detection helpers run under vitest without Monaco.

// Returns lowercased extension with leading dot, or "" (leading-dot dotfiles have none).
export function extensionForPath(path: string): string {
  const file = path.split("/").pop() ?? path
  const dot = file.lastIndexOf(".")
  return dot > 0 ? file.slice(dot).toLowerCase() : ""
}

// Lowercased filename for case-insensitive lookup against Monaco's `filenames` list.
export function fileNameForPath(path: string): string {
  return (path.split("/").pop() ?? path).toLowerCase()
}
