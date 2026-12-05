// Ephemeral per-page-load driver id shared by `?page=` sockets and `x-dux-page` requests
// (distinct from `browserId.ts` and `connection.ts`); never persisted, logged, or displayed.

export const PAGE_HEADER = "x-dux-page"

// Matches the server's accepted page-id format.
const PAGE_ID = /^[A-Za-z0-9_-]{32,64}$/

// Matches the server's per-request page-id limit.
const MAX_PAGES = 4

let seat: string | null = null
let handed: string[] = []
let editorSurface = false

function mint(): string {
  // Uses getRandomValues rather than randomUUID because dux is served on plain HTTP;
  // 16 bytes (32 hex chars) is the shortest id matching PAGE_ID.
  const bytes = new Uint8Array(16)
  crypto.getRandomValues(bytes)
  return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("")
}

export function pageSeatId(): string {
  if (seat === null) seat = mint()
  return seat
}

/** Marks whether this tab is the standalone editor; leaving it permanently clears adopted opener ids. */
export function setEditorSurface(on: boolean): void {
  editorSurface = on
  if (!on) handed = []
}

/** Adopts opener page ids while on the standalone editor surface; returns true if the held set changed. */
export function adoptOpenerPages(ids: readonly unknown[]): boolean {
  if (!editorSurface) return false
  const own = pageSeatId()
  const next = ids
    .filter((id): id is string => typeof id === "string" && PAGE_ID.test(id) && id !== own)
    .slice(0, MAX_PAGES - 1)
  const changed = next.join(",") !== handed.join(",")
  handed = next
  return changed
}

export function actsForOpener(): boolean {
  return handed.length > 0
}

export function actingPageIds(): string[] {
  return [pageSeatId(), ...handed]
}
