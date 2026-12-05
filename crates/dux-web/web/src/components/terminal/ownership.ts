// Tracks single-driver PTY ownership across handshakes, pty.owner events, and spine
// refreshes; demotion is sticky until an explicit take-over or confirmed self-succession.
import { useEffect, useMemo, useRef, useState } from "react"

import { deviceLabel } from "@/lib/deviceLabel"
import type { PtySocket } from "@/lib/ptySocket"
import {
  appliedPtyOwnerEpoch,
  forgetHeldConnIds,
  handshakeSuperseded,
  heldConnIdStamp,
  isForeground,
  isOwnerAfterHandover,
  onPtyOwner,
  rememberHeldConnId,
  seedDeviceFromConnected,
  seedVerdictFromConnected,
  type HandshakeOwner,
} from "@/lib/ptyOwnership"
import {
  currentRunStamp,
  onServerRunChanged,
  runIdentityConfirmedAs,
} from "@/lib/serverRun"
import { noteAgentPtyOwnership, useDuxSelector } from "@/lib/store"
import { beginTakeoverFlight } from "@/lib/takeoverFlight"
import type { ConnState } from "@/lib/types"

import type {
  ConnectionIdentity,
  OwnershipVerdict,
  TakeoverIntent,
} from "./channels"

type Verdict = "this" | "not" | "pending"

export type TerminalOwnershipDeps = {
  id: string
  // paneCover row key claimed by takeOver().
  row: string
  kind: "agent" | "terminal"
  // Events socket state; gates seeding another device's name from handshakes.
  conn: ConnState
  ptyRef: { current: PtySocket | null }
  // Driver id from the spine: null = unowned, undefined = server did not answer.
  spineInputOwner?: string | null
  // Raised manually on take-over because deliberate connect() does not fire onReconnecting.
  setReconnecting: (value: boolean) => void
}

export type TerminalOwnership = {
  // True once confirmed as driver; false while pending (see ownershipKnown).
  isOwner: boolean
  // False until the server answers who drives; hides both input and the take-over card.
  ownershipKnown: boolean
  ownership: OwnershipVerdict
  connId: ConnectionIdentity
  takeoverIntent: TakeoverIntent
  // Seeds verdict and device name from the connected handshake; defers to any
  // strictly newer applied pty.owner epoch.
  seedFromConnected: (
    myConnId: string,
    owner: HandshakeOwner,
    ownerEpoch?: number,
    ownerDevice?: string,
  ) => void
  // Parsed label for the driving device (e.g. "Chrome on macOS"), or null if unknown.
  takeoverLabel: string | null
  // Whether another connection currently drives the PTY (meaningful when !isOwner).
  ownerPresent: boolean
  handshakeSeen: boolean
  // True once the server names this connection as the row's driver; until then
  // an off-screen pane renders as a watcher instead of claiming an unowned row.
  rowConfirmed: boolean
  readRowConfirmed: () => boolean
  // True while the current socket connection has completed its handshake.
  hearingServer: boolean
  connectionLost: boolean
  setConnectionLost: (value: boolean) => void
  notePtyConn: (state: ConnState) => void
  takeOver: () => void
}

export function useTerminalOwnership(
  deps: TerminalOwnershipDeps,
): TerminalOwnership {
  const {
    id,
    row,
    kind,
    conn,
    spineInputOwner,
    ptyRef,
    setReconnecting,
  } = deps

  const [verdict, setVerdictState] = useState<Verdict>("pending")
  const verdictRef = useRef<Verdict>("pending")
  const setVerdict = (next: Verdict) => {
    verdictRef.current = next
    setVerdictState(next)
  }
  const ownership = useMemo<OwnershipVerdict>(
    () => ({
      read: () => verdictRef.current === "this",
      write: (mine) => {
        verdictRef.current = mine ? "this" : "not"
        setVerdictState(verdictRef.current)
      },
    }),
    [],
  )
  const isOwner = verdict === "this"

  const myConnIdRef = useRef<string | null>(null)
  const [rowConfirmed, setRowConfirmedState] = useState(false)
  const rowConfirmedRef = useRef(false)
  const setRowConfirmed = (confirmed: boolean) => {
    rowConfirmedRef.current = confirmed
    setRowConfirmedState(confirmed)
  }
  // Server restarts reset connection IDs from zero, so clear remembered IDs on a
  // confirmed run change (ordinary events reconnects keep them for self-succession).
  useEffect(() => onServerRunChanged(forgetHeldConnIds), [])
  const ownGhostOfThisRun = (id: string): boolean => {
    const stamp = heldConnIdStamp(id)
    return stamp !== undefined && runIdentityConfirmedAs(stamp)
  }
  const [hearingServer, setHearingServer] = useState(false)
  const connId = useMemo<ConnectionIdentity>(
    () => ({
      read: () => myConnIdRef.current,
      write: (next) => {
        // Connection IDs are set on handshake and cleared on every open or drop.
        setHearingServer(next !== null)
        if (next !== null) rememberHeldConnId(next, currentRunStamp())
        // A new connection has not been named the row's driver yet.
        if (next !== myConnIdRef.current) {
          rowConfirmedRef.current = false
          setRowConfirmedState(false)
        }
        myConnIdRef.current = next
      },
    }),
    [],
  )
  const takeoverArmedRef = useRef(false)
  // Expected owner for conditional self-succession; undefined for an unconditional press.
  const takeoverExpectedRef = useRef<string | undefined>(undefined)
  // Outlives takeoverArmedRef until an ownership answer lands, shielding a
  // pressed take-over from stale spine documents predating the grant.
  const pressedClaimRef = useRef(false)
  // Settler for the row's in-flight take-over gate in takeoverFlight.ts.
  const flightRef = useRef<((landed: boolean) => void) | null>(null)
  const settleFlight = (landed: boolean) => {
    flightRef.current?.(landed)
    flightRef.current = null
  }
  useEffect(() => () => settleFlight(false), [])
  // Latest applied pty.owner state, used to judge superseded handshakes.
  const newestEventFreedRef = useRef(false)
  const newestEventOwnerRef = useRef<string | null>(null)
  const takeoverIntent = useMemo<TakeoverIntent>(
    () => ({
      read: () => takeoverArmedRef.current,
      expectedOwner: () => takeoverExpectedRef.current,
      arm: (expectedOwner) => {
        takeoverArmedRef.current = true
        takeoverExpectedRef.current = expectedOwner
      },
      clear: () => {
        takeoverArmedRef.current = false
        takeoverExpectedRef.current = undefined
      },
    }),
    [],
  )

  // Raw User-Agent of the current foreign driver, paired with its connection id.
  const [takeoverDevice, setTakeoverDevice] = useState<string | null>(null)
  const takeoverDeviceOwnerRef = useRef<string | null>(null)
  // Ref mirror read by mount-wired socket callbacks so superseded handshakes keep the name.
  const takeoverDeviceRef = useRef<string | null>(null)
  const setTakeoverDeviceFor = (
    device: string | null,
    ownerId: string | null,
  ) => {
    takeoverDeviceOwnerRef.current = device === null ? null : ownerId
    takeoverDeviceRef.current = device
    setTakeoverDevice(device)
  }
  // Pessimistic default before handshake: generic "another device" copy is never wrong.
  const [ownerPresent, setOwnerPresent] = useState(true)
  const [connectionLost, setConnectionLost] = useState(false)
  const [handshakeSeen, setHandshakeSeen] = useState(false)
  const handshakeSeenRef = useRef(false)
  const eventHeardRef = useRef(false)
  // The newest ownership epoch this pane heard from a handshake or `pty.owner`;
  // unlike the page's applied marks it survives an events reconnect.
  const heardEpochRef = useRef<number | undefined>(undefined)
  const noteHeardEpoch = (epoch: number | undefined) => {
    if (epoch === undefined) return
    heardEpochRef.current = Math.max(heardEpochRef.current ?? epoch, epoch)
  }
  const spineOwnersEpoch = useDuxSelector((s) => s.spine?.owners_epoch)

  // Reconcile device name and ownership against refetched spine snapshots:
  // a refused conditional self-succession is silent, so the spine is the fallback.
  useEffect(() => {
    if (conn !== "open") return
    if (spineInputOwner === undefined) return
    if (
      spineOwnersEpoch !== undefined &&
      [heardEpochRef.current, appliedPtyOwnerEpoch(id)].some(
        (heard) => heard !== undefined && spineOwnersEpoch < heard,
      )
    ) {
      return
    }
    const myConnId = connId.read()
    if (spineInputOwner !== null && spineInputOwner === myConnId) {
      pressedClaimRef.current = false
      settleFlight(true)
    }
    const named = takeoverDeviceOwnerRef.current
    if (named !== null && spineInputOwner !== named) setTakeoverDeviceFor(null, null)
    if (verdictRef.current === "not") return
    if (spineInputOwner === null) return
    if (spineInputOwner === myConnId) return
    if (heldConnIdStamp(spineInputOwner) !== undefined) return
    if (pressedClaimRef.current) return
    if (!handshakeSeenRef.current) return
    ownership.write(false)
    setOwnerPresent(true)
  }, [conn, spineInputOwner, spineOwnersEpoch, id, connId, ownership])

  // Defers freeing or own-page pty.owner events until the next handshake supplies
  // our connection id; returns false for foreign owners so they demote immediately.
  const awaitsHandshake = (ownerId: string | undefined, freed: boolean): boolean => {
    takeoverIntent.clear()
    if (freed) {
      if (verdictRef.current === "not") return false
      setVerdict("pending")
      setOwnerPresent(false)
      setTakeoverDeviceFor(null, null)
      return true
    }
    const stamp = ownerId === undefined ? undefined : heldConnIdStamp(ownerId)
    if (stamp === undefined) return false
    setOwnerPresent(true)
    setTakeoverDeviceFor(null, null)
    if (verdictRef.current === "this" && runIdentityConfirmedAs(stamp)) return true
    setVerdict("pending")
    return true
  }

  useEffect(() => {
    return onPtyOwner((ptyId, ownerId, device) => {
      if (ptyId !== id) return
      eventHeardRef.current = true
      noteHeardEpoch(appliedPtyOwnerEpoch(id))
      // Any pty.owner event answers an in-flight press and ends its spine shield.
      pressedClaimRef.current = false
      const freed = ownerId === undefined || ownerId === null
      newestEventFreedRef.current = freed
      newestEventOwnerRef.current = freed ? null : (ownerId ?? null)
      // Keep a queued self-succession if its ghost frees the row first: the server
      // grants the flagged frame on a free row, displacing nobody.
      if (freed && takeoverIntent.read() && takeoverIntent.expectedOwner() !== undefined) {
        setOwnerPresent(false)
        return
      }
      if (myConnIdRef.current === null && awaitsHandshake(ownerId, freed)) return
      const mine = isOwnerAfterHandover(ownerId, myConnIdRef.current)
      // Only a named driver settles a take-over flight; a freed row is still ours to claim.
      if (!freed) settleFlight(mine)
      setRowConfirmed(mine)
      setOwnerPresent(!freed)
      ownership.write(mine)
      if (!mine) {
        // An event that does not name this connection retires the armed intent;
        // the bounce handshake handles an unowned PTY without carrying it forward.
        takeoverIntent.clear()
      }
      setTakeoverDeviceFor(mine ? null : (device ?? null), mine ? null : (ownerId ?? null))
    })
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [id])

  // Mirror agent ownership into the store so menus outside the pane disable
  // mutating actions before the spine refetches; unknown falls back to the spine.
  useEffect(() => {
    if (kind !== "agent") return
    if (connectionLost || verdict === "pending") {
      noteAgentPtyOwnership(id, "unknown")
      return
    }
    noteAgentPtyOwnership(id, verdict === "this" ? "mine" : "elsewhere")
    return () => noteAgentPtyOwnership(id, "unknown")
  }, [kind, id, verdict, connectionLost])

  // Handshakes (PTY socket) and pty.owner (events socket) are unordered across
  // sockets, so a strictly newer applied pty.owner epoch supersedes this frame.
  function seedFromConnected(
    myConnId: string,
    owner: HandshakeOwner,
    ownerEpoch?: number,
    ownerDevice?: string,
  ) {
    setHandshakeSeen(true)
    handshakeSeenRef.current = true
    noteHeardEpoch(ownerEpoch)
    const appliedEpoch = appliedPtyOwnerEpoch(id)
    const superseded = handshakeSuperseded(ownerEpoch, appliedEpoch)
    if (!superseded) {
      setOwnerPresent(owner === undefined ? true : owner !== null)
      // Older servers omit owner; treat that as confirmed.
      setRowConfirmed(owner === undefined || owner === myConnId)
      if (owner === myConnId) settleFlight(true)
    }
    // Self-succession: if the server has not yet reaped our dead connection from
    // this run, arm a conditional take-over naming that ghost so nothing is stolen.
    const newestOwner: HandshakeOwner = !superseded
      ? owner
      : eventHeardRef.current
        ? newestEventOwnerRef.current
        : undefined
    if (
      typeof newestOwner === "string" &&
      newestOwner !== myConnId &&
      ownGhostOfThisRun(newestOwner) &&
      isForeground()
    ) {
      takeoverIntent.arm(newestOwner)
    }
    // If our own ghost freed the row after this snapshot, claim it plainly;
    // rows freed by another device stay sticky until an explicit take-over.
    const ghostLetGo =
      superseded &&
      eventHeardRef.current &&
      newestEventFreedRef.current &&
      typeof owner === "string" &&
      owner !== myConnId &&
      ownGhostOfThisRun(owner) &&
      isForeground()
    // The page's other pane claimed the row on the driver id this socket was
    // just seated on, before this handshake landed.
    const eventNamedThisSeat =
      superseded && newestEventOwnerRef.current === myConnId
    if (eventNamedThisSeat) setRowConfirmed(true)
    const mine =
      eventNamedThisSeat ||
      ghostLetGo ||
      seedVerdictFromConnected({
        owner,
        myConnId,
        foreground: isForeground(),
        takeoverArmed: takeoverIntent.read(),
        handshakeEpoch: ownerEpoch,
        appliedEpoch,
        priorVerdict: ownership.read(),
      })
    ownership.write(mine)
    // Seed device name only while the events socket is open; otherwise a planted
    // name cannot receive pty.owner updates and could go stale.
    if (conn === "open") {
      const next = seedDeviceFromConnected({
        mine,
        superseded,
        owner,
        ownerDevice,
        priorDevice: takeoverDeviceRef.current,
      })
      setTakeoverDeviceFor(next, typeof owner === "string" ? owner : null)
    }
  }

  /// The PTY socket own connection state, delivered by the lifecycle.
  ///
  /// `failed` is the hard stop that means LOST, cleared by any retry or reopen.
  /// Any `closed` retires an armed take-over, so an intent never outlives the
  /// socket it was armed for. The take-over's own deliberate close does not
  /// reach here, because `connect()` detaches the orphan handlers first, which
  /// is how the intent survives the one bounce it is meant to ride.
  function notePtyConn(state: ConnState) {
    // A socket parked while hidden closes without retiring its id, so the
    // state itself says the server can no longer be heard.
    if (state !== "open") setHearingServer(false)
    if (state === "failed") {
      setConnectionLost(true)
      takeoverIntent.clear()
      pressedClaimRef.current = false
      settleFlight(false)
      return
    }
    if (state === "closed") {
      takeoverIntent.clear()
      pressedClaimRef.current = false
      settleFlight(false)
      return
    }
    if (state === "connecting" || state === "open") setConnectionLost(false)
  }

  // Take-over is a fresh attach: bouncing the socket resets viewer-era buffer
  // state, and the armed intent rides the new connection's first resize frame.
  function takeOver() {
    // Ignore repeat presses while a take-over bounce is already opening.
    if (takeoverIntent.read()) return
    takeoverIntent.arm()
    pressedClaimRef.current = true
    settleFlight(false)
    flightRef.current = beginTakeoverFlight(row)
    ownership.write(true)
    setTakeoverDeviceFor(null, null)
    const pty = ptyRef.current
    if (pty) {
      // Deliberate connect() skips onReconnecting; onOpen clears this cue.
      setReconnecting(true)
      pty.connect()
    }
  }

  return {
    isOwner,
    ownership,
    connId,
    takeoverIntent,
    seedFromConnected,
    notePtyConn,
    takeoverLabel: deviceLabel(takeoverDevice),
    ownerPresent,
    ownershipKnown: verdict !== "pending",
    handshakeSeen,
    rowConfirmed,
    readRowConfirmed: () => rowConfirmedRef.current,
    hearingServer,
    connectionLost,
    setConnectionLost,
    takeOver,
  }
}
