import { targetPtyId, targetTabDormant } from "@/components/terminalAreaModel"
import { closingTabOf, closingTerminalOf } from "@/lib/closing"
import { usePaneMacroTarget } from "@/lib/paneMacroTarget"
import { useDuxSelector, type SelectedTarget } from "@/lib/store"

export function useMacrosBlockedHint(target: SelectedTarget): string | null {
  const dormant = useDuxSelector((s) => targetTabDormant(target, s))
  const closing = useDuxSelector((s) =>
    target.kind === "terminal"
      ? closingTerminalOf(s.spine, target.terminalId) !== undefined
      : closingTabOf(
          s.spine?.sessions.find((session) => session.id === target.sessionId),
          target.tabId,
        ) !== undefined,
  )
  const pane = usePaneMacroTarget(targetPtyId(target))
  if (closing) {
    return target.kind === "terminal"
      ? "A closing terminal takes no macros"
      : "A closing tab takes no macros"
  }
  if (dormant) return "Start the tab to send macros"
  if (pane?.takeoverCard) return "Take over to send macros"
  return null
}
