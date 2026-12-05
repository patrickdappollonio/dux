// Centralizes server URLs and reads `location` at call time so tests can stub it.

export function apiUrl(path: string): string {
  return path
}

/** WebSocket URL matching the page's scheme (`wss:` on HTTPS to avoid mixed content). */
export function wsUrl(path: string): string {
  const scheme = location.protocol === "https:" ? "wss:" : "ws:"
  return `${scheme}//${location.host}${path}`
}
