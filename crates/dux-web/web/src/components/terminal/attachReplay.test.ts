// @vitest-environment jsdom
import { describe, expect, it } from "vitest"

import type { Terminal } from "@xterm/xterm"

import { createAttachReplay } from "./attachReplay"

// A terminal faithful to the three things this machine depends on: writes are
// QUEUED (the callback fires when the queue is pumped, which is what makes the
// drain gate a real gate rather than a formality), `reset()` is observable, and
// the write order is recorded.
class TermFake {
  log: string[] = []
  private queue: (() => void)[] = []
  write(data: unknown, cb?: () => void) {
    const text =
      typeof data === "string" ? data : new TextDecoder().decode(data as never)
    this.log.push(text === "" ? "drain" : `write:${text}`)
    if (cb) this.queue.push(cb)
  }
  reset() {
    this.log.push("reset")
  }
  /// Deliver every queued write callback, the way xterm does once it has parsed
  /// what it was given. Re-entrant writes queue for the NEXT pump.
  pump() {
    const due = this.queue
    this.queue = []
    for (const cb of due) cb()
  }
}

function bytes(s: string): Uint8Array {
  return new TextEncoder().encode(s)
}

function setup(gen: () => number | null = () => null) {
  const term = new TermFake()
  let firstFrames = 0
  let needsFirstFrame = true
  const attach = createAttachReplay({
    term: term as unknown as Terminal,
    replayGeneration: gen,
    needsFirstFrameResize: () => needsFirstFrame,
    firstFrameLanded: () => {
      firstFrames++
      needsFirstFrame = false
    },
  })
  return {
    term,
    attach,
    firstFrames: () => firstFrames,
    settleFirstFrame: () => {
      needsFirstFrame = false
    },
  }
}

describe("the very first open", () => {
  it("writes the replay straight through, with no reset and no drain", () => {
    const { term, attach } = setup()
    expect(attach.noteOpen()).toMatchObject({ firstOpen: true })
    attach.onBytes(bytes("hello"))
    expect(term.log).toEqual(["write:hello"])
  })

  it("hangs the first-frame resize off the replay write's own callback", () => {
    const { term, attach, firstFrames } = setup()
    attach.noteOpen()
    attach.onBytes(bytes("hello"))
    expect(firstFrames()).toBe(0)
    term.pump()
    expect(firstFrames()).toBe(1)
  })

  it("holds the focus-report window open for exactly the replay's parse", () => {
    const { term, attach } = setup()
    attach.noteOpen()
    expect(attach.replayInFlight()).toBe(false)
    attach.onBytes(bytes("hello"))
    expect(attach.replayInFlight()).toBe(true)
    term.pump()
    expect(attach.replayInFlight()).toBe(false)
  })

  it("opens no window for ordinary live output after the replay", () => {
    const { term, attach } = setup()
    attach.noteOpen()
    attach.onBytes(bytes("replay"))
    term.pump()
    attach.onBytes(bytes("live"))
    expect(attach.replayInFlight()).toBe(false)
    expect(term.log).toEqual(["write:replay", "write:live"])
  })
})

describe("a reconnect", () => {
  it("drains, resets, and only then writes the replay", () => {
    const { term, attach } = setup()
    attach.noteOpen()
    attach.onBytes(bytes("first"))
    term.pump()
    expect(attach.noteOpen()).toMatchObject({ firstOpen: false })
    attach.onBytes(bytes("replay"))
    // Nothing has been written yet: the previous connection's queue is
    // draining.
    expect(term.log).toEqual(["write:first", "drain"])
    term.pump()
    expect(term.log).toEqual(["write:first", "drain", "reset", "write:replay"])
  })

  it("HOLDS bytes that race in mid-drain and writes them in order after the reset", () => {
    const { term, attach } = setup()
    attach.noteOpen()
    attach.onBytes(bytes("first"))
    term.pump()
    attach.noteOpen()
    attach.onBytes(bytes("replay"))
    attach.onBytes(bytes("raced-1"))
    attach.onBytes(bytes("raced-2"))
    term.pump()
    expect(term.log).toEqual([
      "write:first",
      "drain",
      "reset",
      "write:replay",
      "write:raced-1",
      "write:raced-2",
    ])
  })

  it("gives the focus-report window to the replay chunk ONLY, not to the raced-in bytes", () => {
    const { term, attach, settleFirstFrame } = setup()
    settleFirstFrame()
    attach.noteOpen()
    attach.onBytes(bytes("first"))
    term.pump()
    attach.noteOpen()
    attach.onBytes(bytes("replay"))
    attach.onBytes(bytes("raced"))
    term.pump()
    // Both chunks are now queued; only the replay's write carries the counter,
    // so exactly one close is pending.
    expect(attach.replayInFlight()).toBe(true)
    term.pump()
    expect(attach.replayInFlight()).toBe(false)
  })
})

describe("replay idempotency by generation", () => {
  it("drops a replay whose generation was already applied, whole: no reset, no write", () => {
    let gen = 1
    const { term, attach } = setup(() => gen)
    attach.noteOpen()
    attach.onBytes(bytes("replay-1"))
    term.pump()
    // The same generation again (a duplicate replay, or a late blob from a
    // torn-down forwarder).
    attach.noteOpen()
    attach.onBytes(bytes("replay-1-again"))
    term.pump()
    expect(term.log).toEqual(["write:replay-1"])
    // And the connection still works: the next real generation applies.
    gen = 2
    attach.noteOpen()
    attach.onBytes(bytes("replay-2"))
    term.pump()
    term.pump()
    expect(term.log).toContain("write:replay-2")
  })

  // A RESTARTED SERVER RESTARTS THE GENERATION COUNTER, so the new run's first
  // replay carries a LOWER number than this pane already applied and the dedupe
  // drops it whole. The cover then clears (correctly: the dedupe reports the
  // screen as applied) over the PREVIOUS run's picture. A restart the identity
  // probe could not confirm is exactly the case that reaches here, so the
  // high-water mark retires on the unconfirmed answer too.
  it("forgets the applied generation once the run can no longer be vouched for", () => {
    let gen = 7
    const { term, attach } = setup(() => gen)
    attach.noteOpen()
    attach.onBytes(bytes("old-run"))
    term.pump()
    attach.forgetAppliedGeneration()
    gen = 1
    attach.noteOpen()
    attach.onBytes(bytes("new-run"))
    term.pump()
    term.pump()
    expect(term.log).toContain("write:new-run")
  })

  it("always applies an UNTAGGED replay, because an older server sends no generation", () => {
    const { term, attach } = setup(() => null)
    attach.noteOpen()
    attach.onBytes(bytes("a"))
    term.pump()
    attach.noteOpen()
    attach.onBytes(bytes("b"))
    term.pump()
    term.pump()
    expect(term.log.filter((l) => l.startsWith("write:"))).toEqual([
      "write:a",
      "write:b",
    ])
  })

  it("leaves the machine usable after a dropped replay: live bytes still land", () => {
    const { term, attach } = setup(() => 7)
    attach.noteOpen()
    attach.onBytes(bytes("replay"))
    term.pump()
    attach.noteOpen()
    attach.onBytes(bytes("dropped"))
    attach.onBytes(bytes("live"))
    expect(term.log).toEqual(["write:replay", "write:live"])
  })
})

// ATTACH EPOCHS. Every open mints one, and every piece of per-open state is
// keyed to it. Before this, `awaitingRepaint`, `draining`, `heldChunks`,
// `repaintNeedsReset` and `lastAppliedGen` were ONE set of closure variables
// shared across every open of the pane's lifetime, so a close and reopen landing
// mid-drain let the PREVIOUS open's write callback run against the NEW open's
// state: it reset the terminal, flushed the old open's held chunks, and cleared
// `draining` under the new open's feet.
describe("attach epochs", () => {
  it("mints a new epoch per open and reports it on the applied signal", () => {
    const { term, attach } = setup()
    const applied: number[] = []
    attach.onReplayApplied((epoch) => applied.push(epoch))
    const first = attach.noteOpen()
    attach.onBytes(bytes("one"))
    term.pump()
    expect(applied).toEqual([first.epoch])
    const second = attach.noteOpen()
    expect(second.epoch).toBeGreaterThan(first.epoch)
  })

  it("counts a generation-deduped replay as applied, or the cover would hang on a duplicate", () => {
    const { term, attach } = setup(() => 4)
    const applied: number[] = []
    attach.onReplayApplied((epoch) => applied.push(epoch))
    attach.noteOpen()
    attach.onBytes(bytes("replay"))
    term.pump()
    expect(applied).toHaveLength(1)
    // The duplicate is dropped whole (no reset, no write) and must STILL report
    // applied, for its own epoch: nothing else will ever clear this open's cover.
    const dup = attach.noteOpen()
    attach.onBytes(bytes("replay-again"))
    expect(applied).toEqual([applied[0], dup.epoch])
  })

  it("fires the applied signal exactly once per open", () => {
    const { term, attach } = setup()
    const applied: number[] = []
    attach.onReplayApplied((epoch) => applied.push(epoch))
    attach.noteOpen()
    attach.onBytes(bytes("replay"))
    attach.onBytes(bytes("live"))
    term.pump()
    term.pump()
    expect(applied).toHaveLength(1)
  })

  // (a) The reopen lands between noteOpen() and the first binary frame.
  it("a reopen before the first frame answers for the NEW epoch alone", () => {
    const { term, attach } = setup()
    const applied: number[] = []
    attach.onReplayApplied((epoch) => applied.push(epoch))
    attach.noteOpen()
    attach.onBytes(bytes("first"))
    term.pump()
    applied.length = 0
    // Superseded before a byte arrived.
    attach.noteOpen()
    const live = attach.noteOpen()
    attach.onBytes(bytes("second"))
    term.pump()
    term.pump()
    expect(applied).toEqual([live.epoch])
    expect(term.log.at(-1)).toBe("write:second")
  })

  // (b) The reopen lands MID-DRAIN, and the old drain callback fires afterwards.
  it("a drain callback from a superseded open is inert, and discards its held chunks", () => {
    const { term, attach } = setup()
    const applied: number[] = []
    attach.onReplayApplied((epoch) => applied.push(epoch))
    attach.noteOpen()
    attach.onBytes(bytes("first"))
    term.pump()
    applied.length = 0
    term.log.length = 0

    // A reconnect: this open drains before resetting.
    attach.noteOpen()
    attach.onBytes(bytes("stale-replay"))
    expect(term.log).toEqual(["drain"])
    // The socket drops and reopens BEFORE that drain callback runs.
    const fresh = attach.noteOpen()
    attach.onBytes(bytes("fresh-replay"))
    // Now both drains complete, oldest first.
    term.pump()
    term.pump()
    term.pump()

    // The superseded open's drain wrote nothing: its held chunk belongs to a
    // byte stream the server has already replaced.
    expect(term.log).not.toContain("write:stale-replay")
    expect(term.log).toContain("write:fresh-replay")
    // And exactly one applied signal, for the live epoch.
    expect(applied).toEqual([fresh.epoch])
  })

  // (c) The reopen lands mid-`writeReplayChunk`, and the old completion callback
  // fires afterwards.
  it("a replay write callback from a superseded open neither re-signals nor reopens the focus window", () => {
    const { term, attach } = setup()
    const applied: number[] = []
    attach.onReplayApplied((epoch) => applied.push(epoch))
    attach.noteOpen()
    attach.onBytes(bytes("first"))
    // The first open's replay is queued but NOT parsed yet.
    applied.length = 0
    const fresh = attach.noteOpen()
    attach.onBytes(bytes("second"))
    // Pump everything: the superseded write's callback runs first.
    term.pump()
    term.pump()
    term.pump()
    expect(applied).toEqual([fresh.epoch])
    // The window is closed: a superseded callback must not leave the counter
    // stuck open, and must not have decremented the live epoch's own count.
    expect(attach.replayInFlight()).toBe(false)
  })

  it("keeps the generation dedupe on the MACHINE rather than per epoch, so a live open still applies", () => {
    let gen = 1
    const { term, attach } = setup(() => gen)
    attach.noteOpen()
    attach.onBytes(bytes("gen-1"))
    term.pump()
    // A new open whose replay carries a NEW generation still applies after a
    // superseded sibling: the dedupe mark is the machine's, not the epoch's, and
    // a stale open must not have banked a generation the live one then drops.
    attach.noteOpen()
    gen = 2
    attach.noteOpen()
    attach.onBytes(bytes("gen-2"))
    term.pump()
    term.pump()
    expect(term.log).toContain("write:gen-2")
  })

  it("draws a replay whose generation a superseded drain discarded unwritten", () => {
    let gen = 1
    const { term, attach } = setup(() => gen)
    attach.noteOpen()
    attach.onBytes(bytes("gen-1"))
    term.pump()
    term.log.length = 0
    gen = 2
    attach.noteOpen()
    attach.onBytes(bytes("gen-2"))
    // The socket drops while that drain is in flight; the next open replays
    // the same generation.
    attach.noteOpen()
    attach.onBytes(bytes("gen-2-again"))
    term.pump()
    term.pump()
    term.pump()
    expect(term.log).toEqual(["drain", "drain", "reset", "write:gen-2-again"])
  })
})

describe("the SGR colon form is respelled on the way in", () => {
  it("respells the live stream, which is where the mis-parse showed", () => {
    const { term, attach } = setup()
    attach.noteOpen()
    attach.onBytes(bytes("replay"))
    term.pump()
    attach.onBytes(bytes("\x1b[48:2:0:128:128mteal"))
    expect(term.log).toEqual([
      "write:replay",
      "write:\x1b[48:2::0:128:128mteal",
    ])
  })

  it("respells the replay too, which is already correct and must stay so", () => {
    const { term, attach } = setup()
    attach.noteOpen()
    attach.onBytes(bytes("\x1b[48:2::0:128:128mteal"))
    expect(term.log).toEqual(["write:\x1b[48:2::0:128:128mteal"])
  })

  it("respells a sequence split across two socket frames", () => {
    const { term, attach } = setup()
    attach.noteOpen()
    attach.onBytes(bytes("replay"))
    term.pump()
    attach.onBytes(bytes("\x1b[48:2:0:1"))
    attach.onBytes(bytes("28:128mteal"))
    expect(term.log.join("")).toBe(
      "write:replaywrite:\x1b[48:2::0:128:128mteal",
    )
  })

  it("writes nothing for a frame that is entirely a half-read sequence", () => {
    const { term, attach, firstFrames } = setup()
    attach.noteOpen()
    // The whole frame is the head of a sequence, so there is nothing to paint
    // yet. Writing an empty chunk here would hand the first-frame resize a
    // completion callback for a write that painted nothing.
    attach.onBytes(bytes("\x1b[48:2:0"))
    expect(term.log).toEqual([])
    term.pump()
    expect(firstFrames()).toBe(0)
    attach.onBytes(bytes(":128:128mteal"))
    expect(term.log).toEqual(["write:\x1b[48:2::0:128:128mteal"])
    term.pump()
    expect(firstFrames()).toBe(1)
  })

  it("does not report a half-read first frame as the applied replay", () => {
    const { term, attach } = setup()
    const applied: number[] = []
    attach.onReplayApplied((e) => applied.push(e))
    attach.noteOpen()
    // Nothing has been painted, so the cover must stay up.
    attach.onBytes(bytes("\x1b[48:2:0"))
    term.pump()
    expect(applied).toEqual([])
    attach.onBytes(bytes(":128:128mteal"))
    term.pump()
    expect(applied.length).toBe(1)
  })

  it("does not let a half-read frame take the replay's place in the drain queue", () => {
    const { term, attach, settleFirstFrame } = setup()
    settleFirstFrame()
    attach.noteOpen()
    attach.onBytes(bytes("first"))
    term.pump()
    attach.noteOpen()
    // A frame arriving before the replay that is entirely a half-read sequence
    // must not seed the held chunks: the replay behind it would then be
    // chunks[1] and lose the focus-report suppression window.
    attach.onBytes(bytes("\x1b[48:2:0"))
    attach.onBytes(bytes(":128:128mreplay"))
    term.pump()
    expect(attach.replayInFlight()).toBe(true)
    expect(term.log).toEqual([
      "write:first",
      "drain",
      "reset",
      "write:\x1b[48:2::0:128:128mreplay",
    ])
  })

  it("still lets an empty repaint frame through, since a quiet pty sends one", () => {
    const { term, attach } = setup()
    attach.noteOpen()
    attach.onBytes(new Uint8Array(0))
    expect(term.log).toEqual(["drain"])
  })

  it("drops a half-read sequence when the socket reopens", () => {
    const { term, attach } = setup()
    attach.noteOpen()
    attach.onBytes(bytes("replay"))
    term.pump()
    // A dying socket cut a sequence in half. The reopened stream starts at the
    // replay, so the orphan must not be glued to its front.
    attach.onBytes(bytes("\x1b[48:2:0"))
    attach.noteOpen()
    attach.onBytes(bytes("fresh"))
    term.pump()
    expect(term.log).toEqual(["write:replay", "drain", "reset", "write:fresh"])
  })
})

describe("the output hold", () => {
  // The machine with a hold-aware resize side: `resizeHeld` records each call,
  // so a test sees when the resize hold is taken and when it is let go.
  function holdSetup(holdCapBytes?: number) {
    const term = new TermFake()
    const resizeHeld: boolean[] = []
    const ended: string[] = []
    const attach = createAttachReplay({
      term: term as unknown as Terminal,
      replayGeneration: () => null,
      needsFirstFrameResize: () => false,
      firstFrameLanded: () => {},
      holdResize: (held) => resizeHeld.push(held),
      holdCapBytes,
    })
    attach.outputHold.onEnded((reason) => ended.push(reason))
    // Past the first open's replay, so what follows is live output.
    attach.noteOpen()
    attach.onBytes(bytes("replay"))
    term.pump()
    term.log.length = 0
    return { term, attach, hold: attach.outputHold, resizeHeld, ended }
  }

  it("writes nothing while held, then everything in arrival order on release", () => {
    const { term, attach, hold } = holdSetup()
    hold.hold()
    expect(hold.held()).toBe(true)
    attach.onBytes(bytes("a"))
    attach.onBytes(bytes("b"))
    attach.onBytes(bytes("c"))
    expect(term.log).toEqual([])
    hold.release()
    expect(hold.held()).toBe(false)
    expect(term.log).toEqual(["write:a", "write:b", "write:c", "drain"])
    // Output after the release goes straight through again.
    attach.onBytes(bytes("d"))
    expect(term.log.at(-1)).toBe("write:d")
  })

  it("lets resizes go only once the released bytes have parsed, at the size they were drawn for", () => {
    const { term, attach, hold, resizeHeld } = holdSetup()
    hold.hold()
    expect(resizeHeld).toEqual([true])
    attach.onBytes(bytes("a"))
    hold.release()
    expect(resizeHeld).toEqual([true])
    term.pump()
    expect(resizeHeld).toEqual([true, false])
  })

  it("keeps the resize hold when a new hold starts before the released bytes parse", () => {
    const { term, hold, resizeHeld } = holdSetup()
    hold.hold()
    hold.release()
    hold.hold()
    term.pump()
    expect(resizeHeld).toEqual([true, true])
    expect(hold.held()).toBe(true)
    // Two releases in flight let go once, when the later one's bytes parse.
    hold.release()
    hold.hold()
    hold.release()
    term.pump()
    expect(resizeHeld).toEqual([true, true, true, false])
  })

  it("touches neither the terminal nor the resize hold when nobody holds", () => {
    const { term, attach, hold, resizeHeld, ended } = holdSetup()
    hold.release()
    attach.onBytes(bytes("live"))
    attach.noteOpen()
    attach.onBytes(bytes("replay-2"))
    term.pump()
    expect(term.log).toEqual(["write:live", "drain", "reset", "write:replay-2"])
    expect(resizeHeld).toEqual([])
    expect(ended).toEqual([])
  })

  it("ends itself past the cap in bytes, writes everything once, and says why", () => {
    const { term, attach, hold, resizeHeld, ended } = holdSetup(8)
    hold.hold()
    attach.onBytes(bytes("1234"))
    attach.onBytes(bytes("5678"))
    // Exactly at the cap still holds.
    expect(term.log).toEqual([])
    expect(ended).toEqual([])
    attach.onBytes(bytes("9"))
    expect(hold.held()).toBe(false)
    expect(ended).toEqual(["cap"])
    expect(term.log).toEqual(["write:1234", "write:5678", "write:9", "drain"])
    term.pump()
    expect(resizeHeld).toEqual([true, false])
    attach.onBytes(bytes("after"))
    expect(term.log.at(-1)).toBe("write:after")
  })

  it("counts the cap per hold, not across holds", () => {
    const { term, attach, hold, ended } = holdSetup(8)
    hold.hold()
    attach.onBytes(bytes("123456"))
    hold.release()
    hold.hold()
    attach.onBytes(bytes("123456"))
    expect(hold.held()).toBe(true)
    expect(ended).toEqual([])
    expect(term.log).toEqual(["write:123456", "drain"])
  })

  it("ends on a reconnect: held bytes land before the drain and reset, the replay after, none twice", () => {
    const { term, attach, hold, resizeHeld, ended } = holdSetup()
    hold.hold()
    attach.onBytes(bytes("held-1"))
    attach.onBytes(bytes("held-2"))
    expect(attach.noteOpen()).toMatchObject({ firstOpen: false })
    expect(hold.held()).toBe(false)
    expect(ended).toEqual(["reconnect"])
    attach.onBytes(bytes("replay-2"))
    attach.onBytes(bytes("raced"))
    term.pump()
    term.pump()
    expect(term.log).toEqual([
      "write:held-1",
      "write:held-2",
      // The held bytes' own drain, which lets the resize hold go.
      "drain",
      // The reconnect's drain, then its reset and replay.
      "drain",
      "reset",
      "write:replay-2",
      "write:raced",
    ])
    expect(resizeHeld).toEqual([true, false])
  })

  it("holds a reconnect's replay that arrives during a hold and applies it as the replay on release", () => {
    const { term, attach, hold } = holdSetup()
    attach.noteOpen()
    hold.hold()
    attach.onBytes(bytes("replay-2"))
    attach.onBytes(bytes("live"))
    term.pump()
    expect(term.log).toEqual([])
    hold.release()
    term.pump()
    expect(term.log).toEqual([
      "drain",
      "drain",
      "reset",
      "write:replay-2",
      "write:live",
    ])
    expect(attach.replayInFlight()).toBe(true)
  })

  it("runs a grid change after the held bytes before it and before the ones after it", () => {
    const { term, attach, hold } = holdSetup()
    const grids: string[] = []
    hold.hold()
    attach.onBytes(bytes("old-size"))
    attach.inOrder(() => grids.push(`grid after ${term.log.join(",")}`))
    attach.onBytes(bytes("new-size"))
    expect(term.log).toEqual([])
    expect(grids).toEqual([])
    hold.release()
    // The grid change rides an empty write between the two, so xterm runs it
    // once the first has parsed and before it parses the second.
    expect(term.log).toEqual(["write:old-size", "drain", "write:new-size", "drain"])
    expect(grids).toEqual([])
    term.pump()
    expect(grids).toHaveLength(1)
  })

  it("runs a grid change at once when nothing is held", () => {
    const { term, attach } = holdSetup()
    let ran = 0
    attach.inOrder(() => ran++)
    expect(ran).toBe(1)
    expect(term.log).toEqual([])
  })

  it("drops a held grid change once a reconnect supersedes its stream", () => {
    const { term, attach, hold } = holdSetup()
    let ran = 0
    hold.hold()
    attach.onBytes(bytes("held"))
    attach.inOrder(() => ran++)
    attach.noteOpen()
    term.pump()
    term.pump()
    expect(ran).toBe(0)
  })

  it("says the screen has settled once nothing written before the hold is left to parse", () => {
    const { term, attach, hold } = holdSetup()
    attach.onBytes(bytes("live"))
    let settled = 0
    hold.hold(() => settled++)
    expect(settled).toBe(0)
    term.pump()
    expect(settled).toBe(1)
    expect(term.log).toEqual(["write:live", "drain"])
  })

  it("says the screen has settled only after a reconnect's drain in flight has written its replay", () => {
    const { term, attach, hold } = holdSetup()
    attach.noteOpen()
    attach.onBytes(bytes("replay-2"))
    attach.onBytes(bytes("raced"))
    const seen: string[][] = []
    hold.hold(() => seen.push([...term.log]))
    term.pump()
    expect(seen).toEqual([])
    term.pump()
    expect(seen).toEqual([["drain", "reset", "write:replay-2", "write:raced", "drain"]])
  })

  it("says nothing settled for a hold that was released first", () => {
    const { term, hold } = holdSetup()
    let settled = 0
    hold.hold(() => settled++)
    hold.release()
    term.pump()
    expect(settled).toBe(0)
  })

  it("ends a hold taken before the first open as a connect, not a reconnect", () => {
    const term = new TermFake()
    const attach = createAttachReplay({
      term: term as unknown as Terminal,
      replayGeneration: () => null,
      needsFirstFrameResize: () => false,
      firstFrameLanded: () => {},
    })
    const ended: string[] = []
    attach.outputHold.onEnded((reason) => ended.push(reason))
    attach.outputHold.hold()
    expect(attach.noteOpen()).toMatchObject({ firstOpen: true })
    expect(ended).toEqual(["connect"])
  })

  it("drops what a stream held before its replay was drawn when a reconnect supersedes it, so the new replay is drawn", () => {
    let gen: number | null = 1
    const term = new TermFake()
    const attach = createAttachReplay({
      term: term as unknown as Terminal,
      replayGeneration: () => gen,
      needsFirstFrameResize: () => false,
      firstFrameLanded: () => {},
    })
    const ended: string[] = []
    attach.outputHold.onEnded((reason) => ended.push(reason))
    attach.noteOpen()
    attach.onBytes(bytes("replay-1"))
    term.pump()
    term.log.length = 0
    // A reconnect whose replay arrives while held, then another drop before it is drawn.
    attach.noteOpen()
    attach.outputHold.hold()
    gen = 2
    attach.onBytes(bytes("replay-2"))
    attach.noteOpen()
    expect(ended).toEqual(["reconnect"])
    // The same generation again, since nothing new was written in between.
    attach.onBytes(bytes("replay-3"))
    term.pump()
    term.pump()
    expect(term.log).not.toContain("write:replay-2")
    expect(term.log.slice(-2)).toEqual(["reset", "write:replay-3"])
  })

  it("ends on teardown: held bytes are written once and the resize hold is left to the teardown", () => {
    const { term, attach, hold, resizeHeld, ended } = holdSetup()
    hold.hold()
    attach.onBytes(bytes("held"))
    attach.dispose()
    expect(hold.held()).toBe(false)
    expect(term.log).toEqual(["write:held"])
    term.pump()
    expect(resizeHeld).toEqual([true])
    expect(ended).toEqual([])
  })
})
