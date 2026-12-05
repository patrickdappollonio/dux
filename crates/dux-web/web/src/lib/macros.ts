// Web sends macro bytes directly to the PTY socket, mirroring `dux_core::macros` for payload encoding and surface gating.

import { prose, quotedChip, type Prose } from "@/lib/prose"
import type { MacroSurface, MacroView } from "@/lib/types"
import type { SelectedTarget } from "@/lib/store"

// Mirrors `dux_core::macros::macro_payload_bytes`: encodes every newline form as Alt+Enter
// so multi-line macros enter as one prompt instead of submitting each line.
export function macroPayloadBytes(text: string): Uint8Array {
  const ALT_ENTER = [0x1b, 0x0d] // ESC, CR
  const bytes = new TextEncoder().encode(text)
  const out: number[] = []
  let i = 0
  while (i < bytes.length) {
    const b = bytes[i]
    if (b === 0x0d && bytes[i + 1] === 0x0a) {
      out.push(...ALT_ENTER)
      i += 2
    } else if (b === 0x0a || b === 0x0d) {
      out.push(...ALT_ENTER)
      i += 1
    } else {
      out.push(b)
      i += 1
    }
  }
  return new Uint8Array(out)
}

// Mirrors `dux_core::macros::macro_matches_surface`.
export function macroMatchesSurface(
  macroSurface: MacroSurface,
  targetKind: "agent" | "terminal",
): boolean {
  switch (macroSurface) {
    case "both":
      return true
    case "agent":
      return targetKind === "agent"
    case "terminal":
      return targetKind === "terminal"
  }
}

export function macrosForTarget(
  macros: MacroView[],
  target: SelectedTarget,
): MacroView[] {
  return macros.filter((m) => macroMatchesSurface(m.surface, target.kind))
}

// Order and wording mirror the canonical `config.toml` `[macros]` comment.
export const MACRO_SURFACE_OPTIONS: {
  value: MacroSurface
  label: string
  description: string
}[] = [
  {
    value: "agent",
    label: "Agent",
    description: "Only shown when the agent pane is focused.",
  },
  {
    value: "terminal",
    label: "Terminal",
    description: "Only shown when the terminal pane is focused.",
  },
  {
    value: "both",
    label: "Both",
    description: "Shown on both surfaces.",
  },
]

export interface MacroProblem {
  message: Prose
  index: number
  field: "name" | "text" | "surface"
}

// Client-side UX pre-check; the server re-validates on save.
export function validateMacros(macros: MacroView[]): MacroProblem | null {
  const seen = new Set<string>()
  for (const [index, macro] of macros.entries()) {
    const name = macro.name.trim()
    if (name === "") return { message: prose`Every macro needs a name.`, index, field: "name" }
    if (seen.has(name)) {
      return { message: prose`Duplicate macro name: ${quotedChip(name)}.`, index, field: "name" }
    }
    seen.add(name)
    if (macro.text === "") {
      return { message: prose`Macro ${quotedChip(name)} needs some text.`, index, field: "text" }
    }
    if (!isMacroSurface(macro.surface)) {
      return { message: prose`Macro ${quotedChip(name)} has an unknown surface.`, index, field: "surface" }
    }
  }
  return null
}

export function isMacroSurface(value: string): value is MacroSurface {
  return value === "agent" || value === "terminal" || value === "both"
}

// `origin` indexes the original entry in `baseline` (null if added) so renames stay one edit.
export interface EditedMacro extends MacroView {
  origin: number | null
}

export interface MacrosEdit {
  macros: EditedMacro[]
  baseline: MacroView[]
  version: string | null
  selected: number | null
}

export function savedMacrosEdit(saved: MacroView[], version: string | null): MacrosEdit {
  return {
    macros: saved.map((macro, origin) => ({ ...macro, origin })),
    baseline: saved.map((macro) => ({ ...macro })),
    version,
    selected: null,
  }
}

export function macroTextPreview(text: string, maxChars = 80): string {
  const oneLine = text.replace(/\r\n|\r|\n/g, " ⏎ ")
  const chars = [...oneLine]
  if (chars.length <= maxChars) return oneLine
  return chars.slice(0, maxChars).join("") + "…"
}
