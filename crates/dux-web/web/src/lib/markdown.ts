import { rootApiBase, type EditorRoot } from "@/lib/editorRoot"

const MARKDOWN_EXTENSIONS = [".md", ".markdown", ".mdown", ".mkd", ".mdx"]

export function isMarkdownPath(path: string): boolean {
  const lower = path.toLowerCase()
  return MARKDOWN_EXTENSIONS.some((ext) => lower.endsWith(ext))
}

export function decodeFragment(href: string): string {
  const raw = href.slice(1)
  try {
    return decodeURIComponent(raw)
  } catch {
    return raw
  }
}

// Matches raw `rehype-slug` heading ids and their `rehype-sanitize` `user-content-` clobber prefix.
export function previewFragmentTarget(
  container: HTMLElement,
  fragment: string,
): HTMLElement | null {
  if (!fragment) return null
  // Compare ids directly rather than interpolating arbitrary author text into a CSS selector.
  const clobbered = `user-content-${fragment}`
  for (const el of container.querySelectorAll<HTMLElement>("[id]")) {
    if (el.id === fragment || el.id === clobbered) return el
  }
  return null
}

function isExternalUrl(url: string): boolean {
  return /^[a-z][a-z0-9+.-]*:/i.test(url) || url.startsWith("//") || url.startsWith("/")
}

// Resolves a relative asset path against `filePath` (stripping query/hash); returns null if external or escaping root.
export function resolveWorktreeRelative(
  filePath: string,
  src: string,
): string | null {
  if (!src || isExternalUrl(src)) return null
  const bare = src.split(/[?#]/, 1)[0]
  if (!bare) return null
  const slash = filePath.lastIndexOf("/")
  const baseParts = slash === -1 ? [] : filePath.slice(0, slash).split("/")
  const stack: string[] = [...baseParts]
  for (const part of bare.split("/")) {
    if (part === "" || part === ".") continue
    if (part === "..") {
      if (stack.length === 0) return null
      stack.pop()
    } else {
      stack.push(part)
    }
  }
  return stack.length > 0 ? stack.join("/") : null
}

// Builds the same-origin asset proxy URL for relative references; the server re-validates root containment.
export function markdownAssetUrl(
  root: EditorRoot,
  filePath: string,
  src: string,
): string | null {
  const rel = resolveWorktreeRelative(filePath, src)
  if (rel === null) return null
  return `${rootApiBase(root)}/files/raw?path=${encodeURIComponent(rel)}`
}
