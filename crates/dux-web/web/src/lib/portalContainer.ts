import { createContext } from "react"

// Where a menu or tooltip opened inside it is put, when not the page's body: an
// element in the browser's full-screen mode shows nothing outside itself.
export const PortalContainer = createContext<HTMLElement | null>(null)
