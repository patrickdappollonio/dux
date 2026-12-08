import { useEffect, useRef, useState } from "react"

import type { AttachedBlocker } from "@/lib/attached"
import { type Notice, notifyError, notifySuccess, notifyWarning } from "@/lib/notify"
import type { ConfirmAnswer } from "@/lib/store"

/** A confirm dialog's wait for dux, reset per opening and target: the confirm
 * loads until dux answers; a refusal keeps the dialog open with dux's sentence
 * in `refusal`, and an `attached` one names who is attached in `blockers` and
 * turns the confirm into the override.
 * @returns `confirm(send)`, resolving true when the dialog may close; `send`
 * gets the on-screen blockers' keys (null on a plain confirm) and resolves
 * dux's answer. An answer that arrives after the person left the dialog is
 * raised as a notice instead, and a target dux no longer knows closes the
 * dialog with a notice that says so. A request the app stopped waiting for
 * frees the dialog and resolves true if dux later says it took it while the
 * dialog still holds what was sent: `draft` spells what the person chose and
 * typed, and any change to it keeps the dialog as they left it. */
export function useConfirmWait(open: boolean, target: string | null, draft = "") {
  const [blockers, setBlockers] = useState<AttachedBlocker[] | null>(null)
  const [pending, setPending] = useState(false)
  const [refusal, setRefusal] = useState<Notice | null>(null)
  const [refusalTone, setRefusalTone] = useState<"error" | "warning">("error")
  const [refusalRetryable, setRefusalRetryable] = useState(false)
  const [opening, setOpening] = useState({ open, target, generation: 0 })
  const generation = useRef(0)
  const held = useRef(draft)
  const cancelRef = useRef<HTMLButtonElement>(null)

  if (opening.open !== open || opening.target !== target) {
    setOpening({ open, target, generation: opening.generation + 1 })
    setBlockers(null)
    setPending(false)
    setRefusal(null)
    setRefusalTone("error")
    setRefusalRetryable(false)
  }

  useEffect(() => {
    generation.current = opening.generation
  }, [opening.generation])

  useEffect(() => {
    held.current = draft
  }, [draft])

  // Move focus back to Cancel when blockers appear so a repeat keystroke cannot override.
  useEffect(() => {
    if (blockers !== null) cancelRef.current?.focus()
  }, [blockers])

  async function confirm(
    send: (accepted: readonly string[] | null) => Promise<ConfirmAnswer>,
  ): Promise<boolean> {
    const sentIn = generation.current
    const sentDraft = held.current
    setPending(true)
    setRefusal(null)
    setRefusalTone("error")
    setRefusalRetryable(false)
    let answer: ConfirmAnswer
    try {
      answer = await send(blockers === null ? null : blockers.map((blocker) => blocker.key))
    } catch (fault) {
      // A fault in the app is no answer from dux: the dialog is freed and the
      // fault goes on to whoever reports it.
      if (generation.current === sentIn) setPending(false)
      throw fault
    }
    if (generation.current !== sentIn) {
      raiseForLeft(answer)
      return false
    }
    setPending(false)
    switch (answer.kind) {
      case "went":
        return true
      case "gone":
        raiseGone(answer.message)
        return true
      case "attached":
        setBlockers(answer.blockers)
        return false
      case "refused":
        setRefusal(answer.message)
        setRefusalTone(answer.notice === "warning" ? "warning" : "error")
        setRefusalRetryable(answer.retryable === true)
        return false
      case "unanswered": {
        // Freed meanwhile; dux's late answer that it took the request closes
        // the dialog still open on it, so a second press cannot make it twice.
        const late = await answer.later
        return (
          late.kind === "went" && generation.current === sentIn && held.current === sentDraft
        )
      }
    }
  }

  return { blockers, pending, refusal, refusalTone, refusalRetryable, cancelRef, confirm }
}

// The dialog closes, so the notice is what tells a gone target from a change that went.
function raiseGone(message: Notice | null): void {
  if (message !== null) notifyWarning(message)
}

function raiseForLeft(answer: ConfirmAnswer): void {
  switch (answer.kind) {
    case "went":
      if (answer.made !== undefined) notifySuccess(answer.made)
      return
    case "gone":
      raiseGone(answer.message)
      return
    case "attached":
      notifyWarning(answer.message)
      return
    case "refused":
      if (answer.notice === "error") notifyError(answer.message)
      if (answer.notice === "warning") notifyWarning(answer.message)
      return
    case "unanswered":
      return
  }
}
