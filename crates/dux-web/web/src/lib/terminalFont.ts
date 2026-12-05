// Pure font-stack helpers; kept free of internal imports to avoid cycles.
import type { Terminal } from "@xterm/xterm"

// Bundled `@font-face` family names from `index.css` (pinned by `terminalFonts.test.ts`).
export const DUX_MONO_FAMILY = "Dux Mono"
export const DUX_MONO_SYMBOLS_FAMILY = "Dux Mono Symbols"
export const DUX_MONO_FILL_FAMILY = "Dux Mono Fill"

// Matches the "Dux Mono Symbols" `unicode-range` in `index.css` (pinned by `terminalFonts.test.ts`).
export const UNICODE_RANGES =
  "U+2190-21FF, U+2300-23FF, U+2500-25FF, U+2600-27BF, U+2800-28FF, U+E0A0-E0D7"

// Matches the "Dux Mono Fill" `unicode-range` in `index.css` (Adwaita Mono subset).
export const FILL_UNICODE_RANGES =
  "U+2000-2BFF, U+2E00-2E7F, U+1F000-1FBFF"

// Order is load-bearing (pinned by `terminalFonts.test.ts`): Symbols leads for
// single-cell structural glyphs, then Dux Mono for text, before Fill's wider range.
export const DUX_TERMINAL_FONT_STACK =
  `"${DUX_MONO_SYMBOLS_FAMILY}", "${DUX_MONO_FAMILY}", "${DUX_MONO_FILL_FAMILY}", ui-monospace, SFMono-Regular, Menlo, monospace`

// Samples sit inside each face's `unicode-range` so `document.fonts.load` fetches it.
// Faces and ranges are duplicated in `tools/preview-env/tui-shot.js`.
export const TERMINAL_FONT_PRELOADS: readonly {
  family: string
  weight?: "bold"
  sample: string
}[] = [
  { family: DUX_MONO_FAMILY, sample: "Ag" },
  { family: DUX_MONO_FAMILY, weight: "bold", sample: "Ag" },
  // Dingbats (U+2713), Braille (U+28FF), and Box Drawing (U+2500).
  { family: DUX_MONO_SYMBOLS_FAMILY, sample: "✓⣿─" },
  // U+203B is exclusive to the fill face's range so neighbours cannot satisfy it.
  { family: DUX_MONO_FILL_FAMILY, sample: "※✷" },
]

export const MIN_TERMINAL_FONT_SIZE = 8
export const MAX_TERMINAL_FONT_SIZE = 32
export const DEFAULT_TERMINAL_FONT_SIZE = 14

// Mirrors `MAX_TERMINAL_FONT_FAMILY_CHARS` in `crates/dux-core/src/config_effective.rs`.
const MAX_FAMILY_LENGTH = 200

// Stripped because the value feeds xterm's inline CSS `<style>` and
// `document.fonts.load`; intentionally ASCII-only so non-ASCII names fall back.
const SAFE_FAMILY_CHARS = /[^A-Za-z0-9 _\-,'"]/g

function sanitizeFontFamily(value: string): string {
  return value.replace(SAFE_FAMILY_CHARS, "").slice(0, MAX_FAMILY_LENGTH)
}

export function terminalFontFamily(
  userFamily: string | null | undefined,
): string {
  const trimmed = userFamily?.trim()
  if (!trimmed) {
    return DUX_TERMINAL_FONT_STACK
  }
  const safe = sanitizeFontFamily(trimmed)
  if (!safe) {
    return DUX_TERMINAL_FONT_STACK
  }
  return `${safe}, ${DUX_TERMINAL_FONT_STACK}`
}

// Degrades out-of-range values to the default rather than clamping, matching
// `normalized_terminal_font_size` in `crates/dux-core/src/config.rs`.
export function clampTerminalFontSize(value: unknown): number {
  if (value === null || value === undefined || value === "") {
    return DEFAULT_TERMINAL_FONT_SIZE
  }
  const num = typeof value === "number" ? value : Number(value)
  if (!Number.isFinite(num)) {
    return DEFAULT_TERMINAL_FONT_SIZE
  }
  const rounded = Math.round(num)
  if (rounded < MIN_TERMINAL_FONT_SIZE || rounded > MAX_TERMINAL_FONT_SIZE) {
    return DEFAULT_TERMINAL_FONT_SIZE
  }
  return rounded
}

// Best-effort font preload before refitting an open terminal's cell metrics.
// Caller supplies `refitNow`: owners fit to container, watchers recompute shrink font.
export function loadTerminalFontsThenRefit(
  term: Terminal,
  termRef: { current: Terminal | null },
  refitNow: () => void,
  size: number,
  family: string,
): void {
  if (typeof document.fonts?.load !== "function") {
    return
  }
  // Load each bundled face individually so xterm does not cache fallback cell
  // advances before fetch; the user family loads through the full stack.
  const refit = () => {
    if (termRef.current === term) refitNow()
  }
  void Promise.race([
    Promise.all([
      ...TERMINAL_FONT_PRELOADS.map((preload) =>
        document.fonts.load(
          `${preload.weight ? `${preload.weight} ` : ""}${size}px "${preload.family}"`,
          preload.sample,
        ),
      ),
      document.fonts.load(`${size}px ${family}`, "Ag"),
    ]),
    new Promise((resolve) => setTimeout(resolve, 2000)),
  ])
    .then(refit)
    .catch(() => {
      // Deliberately omits `family`: `Promise.all` cannot identify which face failed.
      console.warn("dux: a terminal font failed to load; keeping current metrics")
      refit()
    })
}
