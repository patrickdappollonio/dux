import { fileIconKind } from "@/lib/fileIcons"
import { isMarkdownPath } from "@/lib/markdown"
import { mediaKindForPath } from "@/lib/mediaKinds"
import { extensionForPath } from "@/lib/pathExt"

export function isSvgPath(path: string): boolean {
  return extensionForPath(path) === ".svg"
}

// Raster images render from /raw instead of /read (which rejects files over the
// text size cap before binary sniffing). SVG is excluded and edits as text.
export function isImagePreviewPath(path: string): boolean {
  return fileIconKind(path) === "image" && !isSvgPath(path)
}

// What shows a file that opens from /raw with no text buffer: the picture, or the
// player for video and audio. Null for every file the editor opens as text.
export type FileViewer = "image" | "video" | "audio"

export function viewerForPath(path: string): FileViewer | null {
  if (isImagePreviewPath(path)) return "image"
  return mediaKindForPath(path)
}

// A file with nothing to save, no preview toggle and no diff view.
export function opensInViewer(path: string): boolean {
  return viewerForPath(path) !== null
}

// Text formats with a draft-accurate preview toggle.
export type PreviewKind = "markdown" | "svg"

export function previewKind(path: string): PreviewKind | null {
  if (isMarkdownPath(path)) return "markdown"
  if (isSvgPath(path)) return "svg"
  return null
}
