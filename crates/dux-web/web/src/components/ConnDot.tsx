import { SimpleTooltip } from "@/components/SimpleTooltip"
import { useDux } from "@/lib/store"
import type { ConnState } from "@/lib/types"
import { cn } from "@/lib/utils"

// "closed" uses amber (retrying), reserving red for "failed" (gave up).
const CONN: Record<ConnState, { dot: string; label: string }> = {
  open: { dot: "bg-dux-success", label: "Connected" },
  connecting: { dot: "bg-dux-connecting", label: "Connecting" },
  closed: { dot: "bg-dux-connecting", label: "Reconnecting…" },
  failed: { dot: "bg-dux-error", label: "Connection failed" },
}

export function ConnDot({ className }: { className?: string }) {
  const { conn } = useDux()
  // Fall back to the neutral "connecting" presentation for any unexpected state
  // (e.g. an as-yet-unset store), so the dot never crashes its host header.
  const c = CONN[conn] ?? CONN.connecting
  return (
    <SimpleTooltip content={c.label}>
      <span
        role="status"
        aria-label={c.label}
        className={cn("block size-2.5 shrink-0 rounded-full", c.dot, className)}
      />
    </SimpleTooltip>
  )
}
