import { Maximize2, Minimize2 } from "lucide-react"
import { useRef } from "react"

import { SimpleTooltip } from "@/components/SimpleTooltip"
import { HeaderButton } from "@/components/HeaderButton"
import { useTheaterToggleFocusWhen } from "@/hooks/use-theater"
import { toggleTheater, useDux } from "@/lib/store"

// Computer pane header toggle for theater mode. Pass `settled=false` while
// the header is still measuring overflow so it does not grab and drop focus.
export function TheaterToggle({ settled = true }: { settled?: boolean }) {
  const { theater, selectedTarget } = useDux()
  const ref = useRef<HTMLButtonElement | null>(null)
  useTheaterToggleFocusWhen(ref, !theater && settled)
  if (!selectedTarget) return null
  const label = theater ? "Leave theater mode" : "Theater mode"
  return (
    <SimpleTooltip content={label}>
      <HeaderButton
        ref={ref}
        icon={theater ? <Minimize2 /> : <Maximize2 />}
        label="Theater"
        aria-label={label}
        aria-pressed={theater}
        onClick={() => toggleTheater()}
      />
    </SimpleTooltip>
  )
}
