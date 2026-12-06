import { useEffect, useRef, useState } from "react"

import type { AttachedBlocker } from "@/lib/attached"
import type { ConfirmAnswer } from "@/lib/store"

/** A guarded confirmation's state, reset per opening and target: a refusal keeps
 * the dialog open, names who is attached, and turns its confirm into the override.
 * @returns `confirm(send)`, resolving true when the dialog may close; `send` gets
 * the on-screen blockers' keys (null on a plain confirm) and resolves new blockers or null.
 * `confirmChange(send)` does the same for a `send` that resolves dux's whole
 * answer: it sends once until that answer comes, and keeps dux's sentence in
 * `refusal` for the dialog to show when the answer does not let it close. */
export function useAttachedOverride(open: boolean, target: string | null) {
  const [blockers, setBlockers] = useState<AttachedBlocker[] | null>(null)
  const [pending, setPending] = useState(false)
  const [refusal, setRefusal] = useState<string | null>(null)
  const [opening, setOpening] = useState({ open, target, generation: 0 })
  const generation = useRef(0)
  // The generation a `confirmChange` request is out for, so a second press
  // before the next render sends nothing.
  const sending = useRef<number | null>(null)
  const cancelRef = useRef<HTMLButtonElement>(null)

  if (opening.open !== open || opening.target !== target) {
    setOpening({ open, target, generation: opening.generation + 1 })
    setBlockers(null)
    setPending(false)
    setRefusal(null)
  }

  useEffect(() => {
    generation.current = opening.generation
  }, [opening.generation])

  // Move focus back to Cancel when blockers appear so a repeat keystroke cannot override.
  useEffect(() => {
    if (blockers !== null) cancelRef.current?.focus()
  }, [blockers])

  async function confirm(
    send: (accepted: readonly string[] | null) => Promise<AttachedBlocker[] | null>,
  ): Promise<boolean> {
    const sentIn = generation.current
    setPending(true)
    const refused = await send(
      blockers === null ? null : blockers.map((blocker) => blocker.key),
    )
    if (generation.current !== sentIn) return false
    setPending(false)
    if (refused == null) return true
    setBlockers(refused)
    return false
  }

  async function confirmChange(
    send: (accepted: readonly string[] | null) => Promise<ConfirmAnswer>,
  ): Promise<boolean> {
    const sentIn = generation.current
    if (sending.current === sentIn) return false
    sending.current = sentIn
    setPending(true)
    setRefusal(null)
    const answer = await send(
      blockers === null ? null : blockers.map((blocker) => blocker.key),
    )
    if (sending.current === sentIn) sending.current = null
    if (generation.current !== sentIn) return false
    setPending(false)
    switch (answer.kind) {
      case "went":
      case "gone":
        return true
      case "attached":
        setBlockers(answer.blockers)
        return false
      case "refused":
        setRefusal(answer.message)
        return false
    }
  }

  return { blockers, pending, refusal, cancelRef, confirm, confirmChange }
}
