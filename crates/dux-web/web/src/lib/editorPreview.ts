import { fileIconKind } from "@/lib/fileIcons"
import { isMarkdownPath } from "@/lib/markdown"
import { extensionForPath } from "@/lib/pathExt"

export function isSvgPath(path: string): boolean {
  return extensionForPath(path) === ".svg"
}

// Raster images render from /raw instead of /read (which rejects files over the
// text size cap before binary sniffing). SVG is excluded and edits as text.
export function isImagePreviewPath(path: string): boolean {
  return fileIconKind(path) === "image" && !isSvgPath(path)
}

// Text formats with a draft-accurate preview toggle.
export type PreviewKind = "markdown" | "svg"

export function previewKind(path: string): PreviewKind | null {
  if (isMarkdownPath(path)) return "markdown"
  if (isSvgPath(path)) return "svg"
  return null
}
