import type * as React from "react"
import { useCallback, useRef } from "react"

import { pickFiles } from "@/lib/filePicker"

/** Returns a hidden multi-file `<input>` element to render and an `open()` trigger.
 * Callers must call `open()` synchronously in a click handler to keep user activation. */
export function useFilePicker(): {
  input: React.ReactElement
  open: () => Promise<File[]>
} {
  const ref = useRef<HTMLInputElement | null>(null)
  const open = useCallback(() => {
    const el = ref.current
    return el ? pickFiles(el) : Promise.resolve<File[]>([])
  }, [])
  const input = (
    <input
      ref={ref}
      type="file"
      multiple
      hidden
      aria-hidden="true"
      tabIndex={-1}
      data-testid="file-picker-input"
    />
  )
  return { input, open }
}
