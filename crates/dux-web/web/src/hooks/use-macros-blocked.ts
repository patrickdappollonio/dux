import { targetPtyId, targetTabDormant } from "@/components/terminalAreaModel"
import { usePaneMacroTarget } from "@/lib/paneMacroTarget"
import { useDuxSelector, type SelectedTarget } from "@/lib/store"

export function useMacrosBlockedHint(target: SelectedTarget): string | null {
  const dormant = useDuxSelector((s) => targetTabDormant(target, s))
  const pane = usePaneMacroTarget(targetPtyId(target))
  if (dormant) return "Start the tab to send macros"
  if (pane?.takeoverCard) return "Take over to send macros"
  return null
}
