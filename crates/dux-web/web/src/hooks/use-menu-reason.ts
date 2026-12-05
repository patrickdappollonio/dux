import { useCallback, useId, useState } from "react"

import { proseText, type Prose } from "@/lib/prose"

/** A reason for one or more menu items, made once per sentence a menu can show. */
export interface MenuReasonHandle {
  /** The sentence, or null when nothing it covers is disabled for this reason. */
  readonly text: string | Prose | null
  readonly id: string
  /** Id for `aria-describedby`, undefined until a reason element mounts via `drawnAs`. */
  readonly describedBy: string | undefined
  /** Registers the mounted reason element's id and returns a cleanup callback. */
  readonly drawnAs: (lineId: string) => () => void
}

export function useMenuReason(text: string | Prose | null): MenuReasonHandle {
  const id = useId()
  const [lineId, setLineId] = useState<string | null>(null)
  const drawnAs = useCallback((line: string) => {
    setLineId(line)
    return () => setLineId(null)
  }, [])
  return { text, id, describedBy: text === null ? undefined : (lineId ?? undefined), drawnAs }
}

export function reasonWords(text: string | Prose): string {
  return typeof text === "string" ? text : proseText(text)
}
