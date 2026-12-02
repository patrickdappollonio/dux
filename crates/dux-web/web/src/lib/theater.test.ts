import { beforeEach, describe, expect, it, vi } from "vitest"

import {
  THEATER_STORAGE_PREFIX,
  clearTheaterMemory,
  theaterEscapeAction,
  theaterOwnershipStep,
  theaterOwnershipWatchStart,
  isTypingSurfaceElement,
  readTheaterMemory,
  theaterMemoryKey,
  theaterSerializable,
  topChromeHidden,
  writeTheaterMemory,
} from "./theater"
import { noteTerminalRow } from "./terminals"

function installStorage(): Map<string, string> {
  const mem = new Map<string, string>()
  vi.stubGlobal("localStorage", {
    getItem: (k: string) => mem.get(k) ?? null,
    setItem: (k: string, v: string) => void mem.set(k, String(v)),
    removeItem: (k: string) => void mem.delete(k),
    clear: () => mem.clear(),
  })
  return mem
}

const agent = { kind: "agent", sessionId: "s1", tabId: "t7" } as const
const other = { kind: "agent", sessionId: "s2", tabId: "t9" } as const
const terminal = {
  kind: "terminal",
  terminalId: "tm3",
  owner: { kind: "project", projectId: "p1" },
} as const

describe("theaterMemoryKey", () => {
  it("keys every tab and dock terminal of an agent by the agent's row", () => {
    const row = theaterMemoryKey(agent)
    expect(theaterMemoryKey({ ...agent, tabId: "t8" })).toBe(row)
    expect(
      theaterMemoryKey({
        kind: "terminal",
        terminalId: "tm1",
        owner: { kind: "session", sessionId: "s1" },
      }),
    ).toBe(row)
    expect(theaterMemoryKey(other)).not.toBe(row)
  })

  it("keys a project or standalone terminal by its own row", () => {
    expect(theaterMemoryKey(terminal)).toBe(`${THEATER_STORAGE_PREFIX}terminal:tm3`)
    expect(
      theaterMemoryKey({
        kind: "terminal",
        terminalId: "tm3",
        owner: { kind: "standalone" },
      }),
    ).toBe(`${THEATER_STORAGE_PREFIX}terminal:tm3`)
  })

  it("keys every tab of a terminal row by the row", () => {
    noteTerminalRow("tm4", "trow-1")
    noteTerminalRow("tm5", "trow-1")
    const tab = (terminalId: string) =>
      theaterMemoryKey({ kind: "terminal", terminalId, owner: { kind: "standalone" } })
    expect(tab("tm5")).toBe(tab("tm4"))
    expect(tab("tm4")).not.toBe(theaterMemoryKey(terminal))
  })

  it("has no key for no target", () => {
    expect(theaterMemoryKey(null)).toBeNull()
  })
})

describe("theater memory", () => {
  beforeEach(() => {
    installStorage()
    clearTheaterMemory(theaterMemoryKey(agent))
    clearTheaterMemory(theaterMemoryKey(other))
    clearTheaterMemory(theaterMemoryKey(terminal))
  })

  it("reads false for a pane nobody has put in theater", () => {
    expect(readTheaterMemory(theaterMemoryKey(agent))).toBe(false)
  })

  it("round-trips a written choice", () => {
    writeTheaterMemory(theaterMemoryKey(agent), true)
    expect(readTheaterMemory(theaterMemoryKey(agent))).toBe(true)
    writeTheaterMemory(theaterMemoryKey(agent), false)
    expect(readTheaterMemory(theaterMemoryKey(agent))).toBe(false)
  })

  it("is per row: one agent's memory says nothing about another's", () => {
    writeTheaterMemory(theaterMemoryKey(agent), true)
    expect(readTheaterMemory(theaterMemoryKey(other))).toBe(false)
  })

  it("clears a pane's memory outright", () => {
    writeTheaterMemory(theaterMemoryKey(terminal), true)
    clearTheaterMemory(theaterMemoryKey(terminal))
    expect(readTheaterMemory(theaterMemoryKey(terminal))).toBe(false)
  })

  it("degrades to off when storage throws", () => {
    vi.stubGlobal("localStorage", {
      getItem: () => {
        throw new Error("denied")
      },
      setItem: () => {
        throw new Error("denied")
      },
      removeItem: () => {
        throw new Error("denied")
      },
    })
    expect(() => writeTheaterMemory(theaterMemoryKey(agent), true)).not.toThrow()
    expect(readTheaterMemory(theaterMemoryKey(agent))).toBe(false)
    expect(() => clearTheaterMemory(theaterMemoryKey(agent))).not.toThrow()
  })

  it("writes and reads nothing at all for no target", () => {
    const mem = installStorage()
    writeTheaterMemory(theaterMemoryKey(null), true)
    expect(mem.size).toBe(0)
    expect(readTheaterMemory(theaterMemoryKey(null))).toBe(false)
  })
})

describe("the theater hash modifier", () => {
  it("is a modifier on a position, never on the editor or the changes screen", () => {
    const target = agent
    expect(
      theaterSerializable({ target, changes: false, editor: null, standalone: false }),
    ).toBe(true)
    expect(
      theaterSerializable({ target, changes: true, editor: null, standalone: false }),
    ).toBe(false)
    expect(
      theaterSerializable({
        target,
        changes: false,
        editor: { mode: "file", path: null },
        standalone: false,
      }),
    ).toBe(false)
    expect(
      theaterSerializable({ target: null, changes: false, editor: null, standalone: false }),
    ).toBe(false)
  })
})

describe("theaterEscapeAction", () => {
  const base = {
    type: "keydown",
    key: "Escape",
    ctrlKey: false,
    shiftKey: false,
    altKey: false,
    metaKey: false,
    isComposing: false,
    keyCode: 27,
    inTypingSurface: false,
    defaultPrevented: false,
    theater: true,
  }

  it("exits on a bare Escape outside every typing surface", () => {
    expect(theaterEscapeAction(base)).toBe("exit")
  })

  it("leaves Escape to the PTY while a typing surface has focus", () => {
    expect(theaterEscapeAction({ ...base, inTypingSurface: true })).toBe("none")
  })

  it("does nothing when theater is not on", () => {
    expect(theaterEscapeAction({ ...base, theater: false })).toBe("none")
  })

  it("ignores every other key", () => {
    expect(theaterEscapeAction({ ...base, key: "Enter" })).toBe("none")
  })

  it("ignores a modified Escape, which is somebody else's chord", () => {
    expect(theaterEscapeAction({ ...base, ctrlKey: true })).toBe("none")
    expect(theaterEscapeAction({ ...base, shiftKey: true })).toBe("none")
    expect(theaterEscapeAction({ ...base, altKey: true })).toBe("none")
    expect(theaterEscapeAction({ ...base, metaKey: true })).toBe("none")
  })

  it("never fires mid-composition, where Escape cancels the composition", () => {
    expect(theaterEscapeAction({ ...base, isComposing: true })).toBe("none")
    expect(theaterEscapeAction({ ...base, keyCode: 229 })).toBe("none")
  })

  it("only matches keydown, so keyup cannot double-fire", () => {
    expect(theaterEscapeAction({ ...base, type: "keyup" })).toBe("none")
  })

  it("abstains once an overlay has already answered the Escape", () => {
    // Base UI's dismiss hook calls preventDefault on the Escape that closed a
    // menu, a popover or a dialog, and it listens on the document like this
    // rule does. Without this the one keystroke would close the menu AND leave
    // theater, which is two acts for one press.
    expect(theaterEscapeAction({ ...base, defaultPrevented: true })).toBe("none")
  })

})

describe("theaterOwnershipStep", () => {
  it("says nothing about the foreground guess a mount starts from", () => {
    // `isOwner` is optimistic before the handshake answers, so the very first
    // honest verdict is not a transition. A watcher opening a shared theater
    // link must not enter, exit and clear its memory in one breath.
    const first = theaterOwnershipStep(theaterOwnershipWatchStart, {
      handshakeSeen: false,
      isOwner: true,
    })
    expect(first.lost).toBe(false)
    const verdict = theaterOwnershipStep(first.state, {
      handshakeSeen: true,
      isOwner: false,
    })
    expect(verdict.lost).toBe(false)
  })

  it("reports a real demotion once a verdict has landed", () => {
    const owner = theaterOwnershipStep(theaterOwnershipWatchStart, {
      handshakeSeen: true,
      isOwner: true,
    })
    expect(owner.lost).toBe(false)
    const lost = theaterOwnershipStep(owner.state, {
      handshakeSeen: true,
      isOwner: false,
    })
    expect(lost.lost).toBe(true)
  })

  it("reports the spine correction's demotion too, and only once", () => {
    // The refetched spine naming another connection is the other way a pane
    // loses the pty, and it lands as the same verdict flip.
    let step = theaterOwnershipStep(theaterOwnershipWatchStart, {
      handshakeSeen: true,
      isOwner: true,
    })
    step = theaterOwnershipStep(step.state, {
      handshakeSeen: true,
      isOwner: false,
    })
    expect(step.lost).toBe(true)
    step = theaterOwnershipStep(step.state, {
      handshakeSeen: true,
      isOwner: false,
    })
    expect(step.lost).toBe(false)
  })

  it("arms again after a take-over, so the next loss still counts", () => {
    let step = theaterOwnershipStep(theaterOwnershipWatchStart, {
      handshakeSeen: true,
      isOwner: false,
    })
    step = theaterOwnershipStep(step.state, { handshakeSeen: true, isOwner: true })
    expect(step.lost).toBe(false)
    step = theaterOwnershipStep(step.state, { handshakeSeen: true, isOwner: false })
    expect(step.lost).toBe(true)
  })
})

describe("isTypingSurfaceElement", () => {
  it("recognizes the surfaces a keystroke can be typed into", () => {
    for (const tag of ["input", "textarea", "select"]) {
      expect(isTypingSurfaceElement({ tagName: tag.toUpperCase() })).toBe(true)
    }
  })

  it("recognizes a contenteditable host", () => {
    expect(
      isTypingSurfaceElement({ tagName: "DIV", isContentEditable: true }),
    ).toBe(true)
  })

  it("says no for an ordinary element and for nothing at all", () => {
    expect(isTypingSurfaceElement({ tagName: "DIV" })).toBe(false)
    expect(isTypingSurfaceElement(null)).toBe(false)
  })
})

describe("topChromeHidden", () => {
  it("hides the phone's top chrome for an uncovered pane in theater", () => {
    expect(topChromeHidden({ theater: true, coverOwnsPane: false })).toBe(true)
  })

  it("brings the chrome back while a full-pane cover owns the pane", () => {
    // The bug this pins: the card said another device was driving, the pill was
    // withheld under it, and the phone had nothing left but the browser's Back.
    expect(topChromeHidden({ theater: true, coverOwnsPane: true })).toBe(false)
  })

  it("leaves the chrome up outside theater, covered or not", () => {
    expect(topChromeHidden({ theater: false, coverOwnsPane: false })).toBe(false)
    expect(topChromeHidden({ theater: false, coverOwnsPane: true })).toBe(false)
  })
})
