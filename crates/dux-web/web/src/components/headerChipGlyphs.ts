import { createElement } from "react"
import { Cpu, Folder, GitBranch, SquareTerminal } from "lucide-react"
import type { LucideIcon } from "lucide-react"

import { ProviderIcon } from "@/components/ProviderIcon"
import type { HeaderChipKind } from "@/lib/headerSubject"
import type { ProviderMark } from "@/lib/providerMark"

// Fixed icons per header chip kind, shared by `InsetHeader` and `MobileShell`;
// kept out of `lib/headerSubject.ts` so the model stays free of icon imports.
export const CHIP_GLYPHS: Record<Exclude<HeaderChipKind, "agent">, LucideIcon> = {
  project: Folder,
  branch: GitBranch,
  terminal: SquareTerminal,
  assistant: Cpu,
  directory: Folder,
}

// `mark` is the logo of the CLI the assistant chip names; the agent chip is
// always the robot, and an assistant with no logo keeps the processor icon so
// the two chips never show the same robot.
export function HeaderChipGlyph({
  kind,
  mark,
  className,
}: {
  kind: HeaderChipKind
  mark?: ProviderMark | null
  className?: string
}) {
  if (kind === "agent" || (kind === "assistant" && mark)) {
    return createElement(ProviderIcon, {
      mark: kind === "assistant" ? (mark ?? null) : null,
      "aria-hidden": true,
      className,
    })
  }
  return createElement(CHIP_GLYPHS[kind], {
    "aria-hidden": true,
    className,
  })
}
