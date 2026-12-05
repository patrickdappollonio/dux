// Non-owners heal grid drift by bouncing their own socket (never resizing the PTY),
// debounced past RESIZE_SEND_DEBOUNCE_MS so a drag settles into one reconnect.
import { useEffect, useMemo, useRef, useState } from "react"

import type { PtySocket } from "@/lib/ptySocket"

import type { OwnershipVerdict, TakeoverIntent } from "./channels"
import { plainBounce } from "./plainBounce"
import { VIEWER_HEAL_DEBOUNCE_MS } from "./constants"

export type Grid = { rows: number; cols: number }

// Unknown grids on either side do not count as diverged.
export function gridsDiverge(local: Grid | null, remote: Grid | null): boolean {
  if (!local || !remote) return false
  return local.rows !== remote.rows || local.cols !== remote.cols
}

export function shouldHealByReattaching(state: {
  isOwner: boolean
  takeoverArmed: boolean
  bounceInFlight: boolean
  hasSocket: boolean
  fromHandshake: boolean
  changed: boolean
}): boolean {
  if (state.isOwner) return false
  if (state.takeoverArmed) return false
  if (state.bounceInFlight) return false
  if (!state.hasSocket) return false
  if (state.fromHandshake) return false
  return state.changed
}

export type ViewerGridDeps = {
  ptyRef: { current: PtySocket | null }
  ownership: OwnershipVerdict
  takeoverIntent: TakeoverIntent
  // Raised manually on heal bounces: a deliberate connect() fires no onReconnecting.
  setReconnecting: (value: boolean) => void
}

export type ViewerGrid = {
  remoteGrid: Grid | null
  localGrid: Grid | null
  // Only non-handshake grid changes can trigger a heal bounce.
  noteRemoteGrid: (grid: Grid | null, fromHandshake: boolean) => void
  noteLocalGrid: (grid: Grid) => void
  noteSocketOpen: () => void
  dispose: () => void
}

export function useViewerGrid(deps: ViewerGridDeps): ViewerGrid {
  const { ptyRef, ownership, takeoverIntent, setReconnecting } = deps

  const [remoteGrid, setRemoteGrid] = useState<Grid | null>(null)
  const [localGrid, setLocalGrid] = useState<Grid | null>(null)
  // Mirrors remoteGrid synchronously so two size events in one commit see the first.
  const remoteRef = useRef<Grid | null>(null)
  const healTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined)
  const bouncing = useRef(false)

  const machine = useMemo<ViewerGrid>(() => {
    const clearHeal = () => {
      clearTimeout(healTimer.current)
      healTimer.current = undefined
    }
    return {
      // Populated on return; kept in useMemo so lifecycle callbacks stay stable.
      remoteGrid: null,
      localGrid: null,
      noteRemoteGrid(grid, fromHandshake) {
        const previous = remoteRef.current
        const changed =
          grid !== null && (previous === null || gridsDiverge(previous, grid))
        remoteRef.current = grid
        setRemoteGrid(grid)
        const heal = shouldHealByReattaching({
          isOwner: ownership.read(),
          takeoverArmed: takeoverIntent.read(),
          bounceInFlight: bouncing.current,
          hasSocket: ptyRef.current !== null,
          fromHandshake,
          changed,
        })
        if (!heal) return
        clearHeal()
        healTimer.current = setTimeout(() => {
          healTimer.current = undefined
          // Re-check live guards when the debounce fires; ownership or takeover may have changed.
          const pty = ptyRef.current
          const fire = shouldHealByReattaching({
            isOwner: ownership.read(),
            takeoverArmed: takeoverIntent.read(),
            bounceInFlight: bouncing.current,
            hasSocket: pty !== null,
            fromHandshake: false,
            changed: true,
          })
          if (!fire || !pty) return
          bouncing.current = true
          setReconnecting(true)
          plainBounce(pty, takeoverIntent)
        }, VIEWER_HEAL_DEBOUNCE_MS)
      },
      noteLocalGrid(grid) {
        setLocalGrid((prev) =>
          prev && prev.rows === grid.rows && prev.cols === grid.cols
            ? prev
            : grid,
        )
      },
      noteSocketOpen() {
        bouncing.current = false
        // Any socket open rebuilds the buffer, superseding a pending heal.
        clearHeal()
      },
      dispose() {
        clearHeal()
        bouncing.current = false
      },
    }
    // Channels, refs, and setReconnecting are stable; rebuilding would stale lifecycle closures.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  useEffect(() => () => machine.dispose(), [machine])

  return { ...machine, remoteGrid, localGrid }
}
