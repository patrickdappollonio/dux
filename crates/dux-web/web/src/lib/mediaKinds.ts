// The video and audio kinds the editor plays. The list is `mediaKinds.json`, which
// the server reads too, for the content type it sends these files with.

import MEDIA_KINDS from "./mediaKinds.json"
import { extensionForPath } from "@/lib/pathExt"

export type MediaKind = keyof typeof MEDIA_KINDS

const BY_EXTENSION = new Map<string, MediaKind>(
  (Object.keys(MEDIA_KINDS) as MediaKind[]).flatMap((kind) =>
    Object.keys(MEDIA_KINDS[kind]).map((ext) => [`.${ext}`, kind] as const),
  ),
)

export function mediaKindForPath(path: string): MediaKind | null {
  return BY_EXTENSION.get(extensionForPath(path)) ?? null
}
