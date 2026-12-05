// Mirrors TUI resource-monitor formatting (`format_bytes` in `dux-tui/src/app/render.rs` and `dux-core/src/resource_stats.rs`).

const KIB = 1024
const MIB = KIB * 1024
const GIB = MIB * 1024

export function formatBytes(bytes: number): string {
  if (bytes >= GIB) return `${(bytes / GIB).toFixed(1)} GiB`
  if (bytes >= MIB) return `${(bytes / MIB).toFixed(1)} MiB`
  if (bytes >= KIB) return `${(bytes / KIB).toFixed(0)} KiB`
  return `${bytes} B`
}

// Rounds decimal text half-up instead of `toFixed` to match `dux_core::resource_stats::format_cpu_percent`
// (`cpu_percent_cross_language.json`); values above 100% are intentionally unclamped.
export function formatCpu(percent: number): string {
  if (!Number.isFinite(percent) || percent <= 0) return `${percent.toFixed(1)}%`
  if (percent < 0.05) return "<0.1%"
  const decimal = String(percent)
  // Fall back when String() uses scientific notation, which decimal digit rounding does not handle.
  if (decimal.includes("e")) return `${percent.toFixed(1)}%`
  return `${roundDecimalToTenth(decimal)}%`
}

// Half-up rounding on decimal digits; mirrors `round_decimal_to_tenth` in `dux-core/src/resource_stats.rs`.
function roundDecimalToTenth(decimal: string): string {
  const [whole, fraction = ""] = decimal.split(".")
  const padded = `${fraction}00`
  const digits = `${whole}${padded[0]}`.split("")
  if (padded[1] >= "5") {
    let at = digits.length
    for (;;) {
      if (at === 0) {
        digits.unshift("1")
        break
      }
      at -= 1
      if (digits[at] === "9") {
        digits[at] = "0"
      } else {
        digits[at] = String(Number(digits[at]) + 1)
        break
      }
    }
  }
  const last = digits.pop()
  return `${digits.join("")}.${last}`
}
