// The video and audio kinds the editor plays. The list is `mediaKinds.json`, which
// the server reads too, for the content type it sends these files with.

import MEDIA_KINDS from "./mediaKinds.json"
import { extensionForPath } from "@/lib/pathExt"

export type MediaKind = keyof typeof MEDIA_KINDS

const BY_EXTENSION = new Map<string, { kind: MediaKind; type: string }>(
  (Object.keys(MEDIA_KINDS) as MediaKind[]).flatMap((kind) =>
    Object.entries(MEDIA_KINDS[kind]).map(([ext, type]) => [`.${ext}`, { kind, type }] as const),
  ),
)

export function mediaKindForPath(path: string): MediaKind | null {
  return BY_EXTENSION.get(extensionForPath(path))?.kind ?? null
}

export function mediaTypeForPath(path: string): string | null {
  return BY_EXTENSION.get(extensionForPath(path))?.type ?? null
}
