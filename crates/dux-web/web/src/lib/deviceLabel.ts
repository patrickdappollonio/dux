// Formats a server-captured `User-Agent` into a take-over card label via ordered
// substring checks; desktop-mode iPads carry no iPad token and read as macOS.

import { stripBidiControls } from "./bidi"

// Order matters: Android UAs include "Linux" and iOS UAs include "like Mac OS X".
function detectOs(ua: string): string | null {
  if (/Android/.test(ua)) return "Android"
  if (/iPhone|iPad|iPod/.test(ua)) return "iOS"
  if (/Windows/.test(ua)) return "Windows"
  if (/Macintosh|Mac OS X/.test(ua)) return "macOS"
  if (/Linux/.test(ua)) return "Linux"
  return null
}

// Order matters: Edge UAs include "Chrome/", Chrome UAs include "Safari/", and
// mobile Edge uses "EdgA/" or "EdgiOS/". Other Chromium browsers fold into Chrome.
function detectBrowser(ua: string): string | null {
  if (/Edg(A|iOS)?\//.test(ua)) return "Edge"
  if (/Firefox\//.test(ua)) return "Firefox"
  if (/Chrome\//.test(ua) || /CriOS\//.test(ua)) return "Chrome"
  if (/Safari\//.test(ua)) return "Safari"
  return null
}

// Mirrors `TUI_DEVICE_LABEL` in dux-core's `background_serve`; matched exactly
// because `User-Agent` is attacker-controlled and rendered as copy.
const TUI_DEVICE_LABEL = "the dux TUI"

// Matches dux-core's `short_device_label` sanitization; trims `\p{White_Space}`
// rather than `String.prototype.trim` so U+FEFF stays, matching Rust's `str::trim`.
const CONTROLS = /\p{Cc}/gu
const EDGE_WHITESPACE = /^\p{White_Space}+|\p{White_Space}+$/gu

function cleaned(text: string): string {
  return stripBidiControls(text.replace(CONTROLS, "")).replace(
    EDGE_WHITESPACE,
    "",
  )
}

export function deviceLabel(
  userAgent: string | null | undefined,
): string | null {
  if (!userAgent) return null
  const ua = cleaned(userAgent)
  if (ua === "") return null
  if (ua === TUI_DEVICE_LABEL) return ua

  const os = detectOs(ua)
  if (os === null) return null

  const browser = detectBrowser(ua)
  return browser === null ? os : `${browser} on ${os}`
}
