// Kept React-free so font-asset tests (`terminalFonts.test.ts`) can import `SPINNER_FRAMES`.

/** Matches `SPINNER_FRAMES` in `crates/dux-tui/src/theme.rs` and `crates/dux-core/src/statusline.rs`. */
export const SPINNER_FRAMES = ["◜", "◠", "◝", "◞", "◡", "◟"]

/** Matches `dux-core`'s status-line spinner cadence (`crates/dux-core/src/statusline.rs`). */
export const SPINNER_FRAME_MS = 100

export const GLYPH_SPINNER_CLASS = "glyph-spinner"
