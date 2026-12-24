import { agentTabSocketGone } from "@/lib/agentTabs"
import { terminalSocketGone } from "@/lib/terminals"
import type { Heartbeat } from "@/lib/heartbeat"
import type { HandshakeOwner } from "@/lib/ptyOwnership"
import type { PtySocket } from "@/lib/ptySocket"
import { handleTabGone, noteOwnPtyConnection } from "@/lib/store"
import type { ConnState } from "@/lib/types"

import type { AttachReplay } from "./attachReplay"
import type { ConnectionIdentity } from "./channels"
import type { LiveSettings } from "./liveValues"
import type { ResizeCoordinator } from "./resizeCoordinator"
import type { Grid } from "./viewerGrid"

type TerminalSocketCallbackOptions = {
  pty: PtySocket
  kind: "agent" | "terminal"
  id: string
  sessionId: string | null
  live: LiveSettings
  connId: ConnectionIdentity
  resize: ResizeCoordinator
  attach: AttachReplay
  beat: Heartbeat
  seedOwnershipFromConnected: (
    myConnId: string,
    owner: HandshakeOwner,
    ownerEpoch?: number,
    ownerDevice?: string,
  ) => void
  noteRemotePtyGrid: (
    grid: Grid | null,
    fromHandshake: boolean,
  ) => void
  noteSocketOpen: () => void
  noteAttachEpoch: (epoch: number) => void
  notePtyConn: (state: ConnState) => void
  setReconnecting: (value: boolean) => void
  resetReplayWait: () => void
}

// Scoped by holder so retiring an id for one pane leaves sibling panes sharing it.
export function retireConnectionIdentity(
  connectionIdentity: ConnectionIdentity,
  holder: unknown,
): boolean {
  const connectionId = connectionIdentity.read()
  if (connectionId === null) return false
  noteOwnPtyConnection(connectionId, false, holder)
  connectionIdentity.write(null)
  return true
}

export function registerTerminalSocketCallbacks(
  options: TerminalSocketCallbackOptions,
): void {
  const {
    pty,
    kind,
    id,
    sessionId,
    live,
    connId,
    resize,
    attach,
    beat,
    seedOwnershipFromConnected,
    noteRemotePtyGrid,
    noteSocketOpen,
    noteAttachEpoch,
    notePtyConn,
    setReconnecting,
    resetReplayWait,
  } = options

  pty.onConnected = (connectionId, owner, ownerEpoch, ownerDevice) => {
    connId.write(connectionId)
    noteOwnPtyConnection(connectionId, true, pty)
    seedOwnershipFromConnected(connectionId, owner, ownerEpoch, ownerDevice)
  }

  pty.onPtyGrid = (grid, fromHandshake) => {
    // Held output was drawn for the grid before this one, so the grid waits its turn.
    attach.inOrder(() => {
      // Adopt the grid before notifying viewerGrid so any replay parses at the PTY's size.
      resize.noteRemoteGrid(grid, fromHandshake)
      noteRemotePtyGrid(grid, fromHandshake)
    })
  }

  pty.onOpen = () => {
    // Clear the prior connection id on open so it cannot answer ownership before the new handshake.
    if (!retireConnectionIdentity(connId, pty)) connId.write(null)
    setReconnecting(false)
    noteSocketOpen()

    const { firstOpen, epoch } = attach.noteOpen()
    resize.noteOpen(firstOpen)
    noteAttachEpoch(epoch)
    resetReplayWait()
    beat.reset()
    resize.resyncToForeground()
  }

  pty.onReconnecting = () => {
    setReconnecting(true)
    retireConnectionIdentity(connId, pty)
  }

  pty.onConn = (connectionState) => {
    if (connectionState === "failed") setReconnecting(false)
    if (connectionState !== "open") beat.reset()
    notePtyConn(connectionState)
  }

  // Includes the first tab: a clean exit promotes a sibling and removes this tab
  // while the session stays up; checking the live tab list avoids false gone before spine load.
  if (kind === "agent" && sessionId !== null) {
    pty.shouldRetry = () =>
      !agentTabSocketGone(live.current.sessionTabs, sessionId, id)
    pty.onGone = () => handleTabGone(sessionId, id)
  }

  // Deliberately leaves pty.onGone unset (unlike agent tabs above): removing a
  // runtime-only terminal from the spine already unmounts the pane.
  if (kind === "terminal") {
    pty.shouldRetry = () => {
      const listed = live.current.terminalListed
      return !terminalSocketGone(listed.now, listed.ever)
    }
  }

  pty.onBeat = (sequence) => beat.noteAnswer(sequence)
}
