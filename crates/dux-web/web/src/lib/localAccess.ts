// Gates "Open in editor" (spawns on the server): allows loopback and RFC1918 LAN IPs,
// excluding Tailscale CGNAT (100.64.0.0/10), public IPs, non-`::1` IPv6, and domains.
export function isLocalAccessHost(hostname: string): boolean {
  const host = hostname.trim().toLowerCase()
  if (isLoopbackName(host)) return true
  const octets = parseIpv4(host)
  return octets !== null && isPrivateIpv4(octets)
}

export function isLoopbackName(host: string): boolean {
  return (
    host === "localhost" ||
    host === "0.0.0.0" ||
    host === "::1" ||
    host === "[::1]" ||
    host.endsWith(".localhost")
  )
}

export function parseIpv4(host: string): [number, number, number, number] | null {
  const m = host.match(/^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/)
  if (!m) return null
  const oct = [m[1], m[2], m[3], m[4]].map((n) => Number(n))
  if (oct.some((n) => n > 255)) return null
  return oct as [number, number, number, number]
}

export function isPrivateIpv4([a, b]: readonly number[]): boolean {
  if (a === 127) return true // 127.0.0.0/8 loopback
  if (a === 10) return true // 10.0.0.0/8
  if (a === 192 && b === 168) return true // 192.168.0.0/16
  if (a === 172 && b >= 16 && b <= 31) return true // 172.16.0.0/12
  return false
}
