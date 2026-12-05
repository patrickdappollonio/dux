// Display-only per-browser profile id kept in localStorage for server browser counts (never a credential).
// Falls back to a page-scoped id when localStorage is unavailable.

export const BROWSER_ID_KEY = "dux:browser-id"

// What the server accepts; anything else found in storage is replaced.
const VALID = /^[A-Za-z0-9_-]{16,64}$/

let pageId: string | null = null

function mint(): string {
  // getRandomValues works on plain-HTTP origins where crypto.randomUUID is unavailable.
  const bytes = new Uint8Array(16)
  crypto.getRandomValues(bytes)
  return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("")
}

function readStored(): string | null {
  try {
    const stored = localStorage.getItem(BROWSER_ID_KEY)
    if (stored !== null && VALID.test(stored)) return stored
  } catch {
    // Unreadable storage: the caller keeps or mints its own.
  }
  return null
}

export function browserId(): string {
  if (pageId !== null) return pageId
  listenForOtherTabs()
  let id = readStored()
  if (id === null) {
    id = mint()
    try {
      localStorage.setItem(BROWSER_ID_KEY, id)
    } catch {
      // Unwritable storage: the id is this page's alone.
    }
    // Re-read after writing so two tabs minting concurrently converge on the
    // last-written id in localStorage.
    id = readStored() ?? id
  }
  pageId = id
  return id
}

let listening = false

// Reads storage rather than `event.newValue` because racing storage events can arrive
// out of order; open sockets adopt the updated id on their next reconnect.
function listenForOtherTabs(): void {
  if (listening || typeof window === "undefined") return
  listening = true
  window.addEventListener("storage", (event) => {
    if (event.key !== BROWSER_ID_KEY || pageId === null) return
    pageId = readStored() ?? pageId
  })
}

export function resetBrowserIdForTests(): void {
  pageId = null
}
