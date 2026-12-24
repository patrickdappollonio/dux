// @vitest-environment jsdom
import { describe, expect, it } from "vitest"

import type { Terminal } from "@xterm/xterm"

import type { Heartbeat } from "@/lib/heartbeat"
import type { PtySocket } from "@/lib/ptySocket"

import { createAttachReplay } from "./attachReplay"
import type { ConnectionIdentity } from "./channels"
import type { LiveSettings } from "./liveValues"
import type { ResizeCoordinator } from "./resizeCoordinator"
import { registerTerminalSocketCallbacks } from "./socketCallbacks"

// A terminal that parses its writes, in order, only when told to, and logs
// each parsed chunk, so a grid change shows where it ran among them.
class ParsingTerm {
  log: string[] = []
  private queue: { text: string; cb?: () => void }[] = []
  write(data: string | Uint8Array, cb?: () => void) {
    const text = typeof data === "string" ? data : new TextDecoder().decode(data)
    this.queue.push({ text, cb })
  }
  reset() {
    this.log.push("reset")
  }
  parse() {
    while (this.queue.length > 0) {
      const { text, cb } = this.queue.shift()!
      if (text !== "") this.log.push(text)
      cb?.()
    }
  }
}

const bytes = (s: string) => new TextEncoder().encode(s)

function setup() {
  const term = new ParsingTerm()
  const attach = createAttachReplay({
    term: term as unknown as Terminal,
    replayGeneration: () => null,
    needsFirstFrameResize: () => false,
    firstFrameLanded: () => {},
  })
  const pty = {} as PtySocket
  registerTerminalSocketCallbacks({
    pty,
    kind: "terminal",
    id: "t1",
    sessionId: null,
    live: {} as LiveSettings,
    connId: { read: () => null, write: () => {} } as unknown as ConnectionIdentity,
    resize: {
      noteRemoteGrid: (grid: { cols: number } | null) => term.log.push(`grid ${grid?.cols}`),
    } as unknown as ResizeCoordinator,
    attach,
    beat: {} as Heartbeat,
    seedOwnershipFromConnected: () => {},
    noteRemotePtyGrid: (grid) => term.log.push(`viewer grid ${grid?.cols}`),
    noteSocketOpen: () => {},
    noteAttachEpoch: () => {},
    notePtyConn: () => {},
    setReconnecting: () => {},
    resetReplayWait: () => {},
  })
  attach.noteOpen()
  attach.onBytes(bytes("replay"))
  term.parse()
  term.log.length = 0
  return { term, attach, pty }
}

describe("a size report from the server", () => {
  it("is applied at once while the output flows", () => {
    const { term, pty } = setup()
    pty.onPtyGrid({ rows: 30, cols: 100 }, false)
    expect(term.log).toEqual(["grid 100", "viewer grid 100"])
  })

  it("waits while the output is held, then lands between the bytes sent before and after it", () => {
    const { term, attach, pty } = setup()
    attach.outputHold.hold()
    attach.onBytes(bytes("drawn at the old size"))
    pty.onPtyGrid({ rows: 30, cols: 100 }, false)
    attach.onBytes(bytes("drawn at the new size"))
    term.parse()
    expect(term.log).toEqual([])
    attach.outputHold.release()
    term.parse()
    expect(term.log).toEqual([
      "drawn at the old size",
      "grid 100",
      "viewer grid 100",
      "drawn at the new size",
    ])
  })
})
