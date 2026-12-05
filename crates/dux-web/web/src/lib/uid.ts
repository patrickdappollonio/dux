/** Generates a client-only tab id; falls back from `crypto.randomUUID` (requires
 * a secure context; absent on plain-HTTP LAN/Tailscale) to `getRandomValues` or `Math.random`. */
export function newClientId(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return crypto.randomUUID()
  }
  if (typeof crypto !== "undefined" && typeof crypto.getRandomValues === "function") {
    const bytes = crypto.getRandomValues(new Uint8Array(16))
    // Stamp RFC 4122 v4 version/variant bits for format parity.
    bytes[6] = (bytes[6] & 0x0f) | 0x40
    bytes[8] = (bytes[8] & 0x3f) | 0x80
    const hex = Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("")
    return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`
  }
  // Client-only tab id (not a server security token), so Math.random suffices without Web Crypto.
  return `id-${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`
}
