import { createElement } from "react"
import { Cpu, Folder, GitBranch, SquareTerminal } from "lucide-react"
import type { LucideIcon } from "lucide-react"

import { ProviderIcon } from "@/components/ProviderIcon"
import type { HeaderChipKind } from "@/lib/headerSubject"
import type { ProviderMark } from "@/lib/providerMark"

// The glyph per chip kind, shared by the desktop header row (`InsetHeader`) and
// the phone header's two lanes (`MobileShell`) so one chip kind can never be
// drawn as two different things. It lives beside the components rather than in
// `lib/headerSubject.ts` because it is the only part of the chip model that
// needs a React icon; the model itself stays free of any component import.
//
// The agent chip is absent because its glyph is the agent's own tool mark,
// which only the render knows: `HeaderChipGlyph` draws it, falling back to the
// robot when dux cannot identify the program. The assistant keeps its own glyph
// rather than borrowing either, so the agent's name and the model behind it are
// not the same kind of thing. `directory` shares the folder because a directory
// is a folder, and the two never appear in one row.
export const CHIP_GLYPHS: Record<Exclude<HeaderChipKind, "agent">, LucideIcon> = {
  project: Folder,
  branch: GitBranch,
  terminal: SquareTerminal,
  assistant: Cpu,
  directory: Folder,
}

/// The one glyph a header chip draws: an agent's tool mark when it is known, the
/// robot when it is not, and the fixed glyph for every other kind.
export function HeaderChipGlyph({
  kind,
  mark,
  className,
}: {
  kind: HeaderChipKind
  mark?: ProviderMark | null
  className?: string
}) {
  if (kind === "agent") {
    return createElement(ProviderIcon, {
      mark: mark ?? null,
      "aria-hidden": true,
      className,
    })
  }
  return createElement(CHIP_GLYPHS[kind], {
    "aria-hidden": true,
    className,
  })
}
