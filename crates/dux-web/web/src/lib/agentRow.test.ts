import { describe, expect, it } from "vitest"

import type { SessionStatus, SessionView } from "@/lib/types"

import { agentRowVisual, ATTENTION_LOOK, FAILED_LOOK, statusDotColorClass } from "./agentRow"
import { stateWord } from "./flatList"

describe("agentRowVisual", () => {
  it("marks an active agent that is streaming output as working", () => {
    expect(agentRowVisual("active", true)).toEqual({
      working: true,
      dimmed: false,
      attention: false,
      typing: false,
      failed: false,
    })
  })

  it("neither works nor dims an idle active agent", () => {
    expect(agentRowVisual("active", false)).toEqual({
      working: false,
      dimmed: false,
      attention: false,
      typing: false,
      failed: false,
    })
  })

  it("dims a detached agent and never marks it working", () => {
    expect(agentRowVisual("detached", false)).toEqual({
      working: false,
      dimmed: true,
      attention: false,
      typing: false,
      failed: false,
    })
    expect(agentRowVisual("detached", true)).toEqual({
      working: false,
      dimmed: true,
      attention: false,
      typing: false,
      failed: false,
    })
  })

  it("dims an exited agent", () => {
    expect(agentRowVisual("exited", false)).toEqual({
      working: false,
      dimmed: true,
      attention: false,
      typing: false,
      failed: false,
    })
  })

  it("turns the working cue OFF under attention, which outranks it", () => {
    // A flagged agent is usually still streaming its permission prompt, and the
    // word it shows is "Needs you". The cue must agree with that word: pulsing
    // the glyph here would also nest an opacity animation inside the attention
    // blink and multiply the two into a much deeper dip.
    expect(agentRowVisual("active", true, true)).toEqual({
      working: false,
      dimmed: false,
      attention: true,
      typing: false,
      failed: false,
    })
    expect(agentRowVisual("active", false, true)).toEqual({
      working: false,
      dimmed: false,
      attention: true,
      typing: false,
      failed: false,
    })
  })

  it("exposes typing for an active typing agent and keeps the working cue OFF", () => {
    expect(agentRowVisual("active", false, false, true)).toEqual({
      working: false,
      dimmed: false,
      attention: false,
      typing: true,
      failed: false,
    })
  })

  it("suppresses the working cue while typing so the two states stay distinct", () => {
    expect(agentRowVisual("active", true, false, true)).toEqual({
      working: false,
      dimmed: false,
      attention: false,
      typing: true,
      failed: false,
    })
  })

  it("keeps the working cue ON when working but not typing", () => {
    expect(agentRowVisual("active", true, false, false)).toEqual({
      working: true,
      dimmed: false,
      attention: false,
      typing: false,
      failed: false,
    })
  })

  it("never reports typing for a non-active agent", () => {
    expect(agentRowVisual("detached", false, false, true).typing).toBe(false)
    expect(agentRowVisual("exited", false, false, true).typing).toBe(false)
  })

  // The cue and the word are two readings of the same row, and a row that
  // pulses while saying something other than "Working" is the bug this pins.
  // Walked over the whole input space rather than sampled, because the ladder
  // has four inputs and the disagreement lived in one corner of it.
  it("fires exactly when the row's state word is the busy one", () => {
    const statuses: SessionStatus[] = ["active", "detached", "exited"]
    for (const status of statuses) {
      for (const working of [false, true]) {
        for (const needsAttention of [false, true]) {
          for (const typing of [false, true]) {
            for (const failed of ["none", "seen", "unseen"] as const) {
              const failedUnseen = failed === "unseen"
              const visual = agentRowVisual(
                status,
                working,
                needsAttention,
                typing,
                failedUnseen,
              )
              const word = stateWord({
                status,
                working,
                needs_attention: needsAttention,
                typing,
                turn_failed: failed !== "none",
                turn_failed_unseen: failedUnseen,
              } as SessionView)
              expect(visual.working).toBe(word.label === "Working")
              // The red pulse calls only while the word says Failed for a failure nobody has seen.
              expect(visual.failed).toBe(word.label === "Failed" && failedUnseen)
            }
          }
        }
      }
    }
  })
})

describe("agentRowVisual for a failed turn", () => {
  it("calls with the failure nobody has seen, below needs-you", () => {
    expect(agentRowVisual("active", true, false, false, true)).toEqual({
      working: false,
      dimmed: false,
      attention: false,
      typing: false,
      failed: true,
    })
    expect(agentRowVisual("active", false, true, false, true).failed).toBe(false)
  })
})

describe("FAILED_LOOK", () => {
  it("is the attention pulse in the error color, still under reduced motion", () => {
    expect(FAILED_LOOK).toBe(ATTENTION_LOOK.replace("text-cyan-100", "text-dux-error"))
  })
})

describe("statusDotColorClass", () => {
  it("uses the cyan-frost attention tint regardless of status when flagged", () => {
    expect(statusDotColorClass("active", true)).toBe("text-cyan-100")
    expect(statusDotColorClass("detached", true)).toBe("text-cyan-100")
    expect(statusDotColorClass("exited", true)).toBe("text-cyan-100")
  })

  it("falls back to the per-status color when not flagged for attention", () => {
    expect(statusDotColorClass("active", false)).toBe("text-dux-active")
    expect(statusDotColorClass("detached", false)).toBe("text-dux-detached")
    expect(statusDotColorClass("exited", false)).toBe("text-muted-foreground")
  })
})
