import { createContext } from "react"

import type { ModalRow } from "./types"

/** Injected hook returning why this device cannot modify a row (`null` if allowed); keeps `Modal` decoupled from the store. */
export const RowReasonContext = createContext<((row: ModalRow) => string | null) | null>(null)
