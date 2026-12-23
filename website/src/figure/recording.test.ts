import { describe, expect, it } from "vitest"

import tourData from "../data/tour.json"
import {
  cutProblem,
  differences,
  diffOpensAt,
  momentTimes,
  OUTPUT_CUT,
  PHONE_OUTPUT_CUT,
  read,
} from "../lib/recordingMoments"
import { frameAt, frameTimes, rowText, screenAt, type Runs, type Tour } from "../lib/tour"
import { DIFF_AT, expectationOf, MOMENTS, spineAt, STILL_AT } from "./workspace"

// THE TIMING GUARD.
//
// The web UI and the phone in the hero change at moments of the terminal UI recording, and
// nothing in the recording tells them when. Each moment is therefore stated as what the
// recording's screen shows (`workspace.ts` SCRIPT) and its time is found in the recording.
// These tests read the screen themselves at each time the windows use, so a recording
// that is re-made, or a time that someone writes in by hand, cannot leave the windows
// out of step with it unnoticed.

const recording = tourData as unknown as Tour

/** The recording's screen `ms` into it, as the hero draws it. */
const screenAtMs = (tour: Tour, ms: number): Runs[] => screenAt(tour, frameAt(frameTimes(tour), ms))

/** A copy of the recording with `from` replaced by `to` in every run of text. */
function edited(tour: Tour, from: string, to: string): Tour {
  return {
    ...tour,
    frames: tour.frames.map(([delay, rows, cursor]) => [
      delay,
      rows.map(([row, runs]) => [row, runs.map((part) => (typeof part === "string" ? part.split(from).join(to) : part))] as [number, Runs]),
      cursor,
    ]),
  }
}

const PROMPT: Record<string, string> = {
  "retry-budget": "> add a bounded retry to the request path",
  "login-redirect": "> fix the redirect loop after login",
}

describe("the moments of the recording the web UI and the phone follow", () => {
  it("each hold where the recording shows what the moment says, and did not a frame before", () => {
    const frames = frameTimes(recording)
    for (const [index, moment] of MOMENTS.entries()) {
      const expected = expectationOf(moment)
      expect(differences(read(screenAtMs(recording, moment.at), recording.rows), expected), `moment ${index + 1} at ${moment.at} ms`).toEqual([])
      const before = frames.filter((t) => t < moment.at).at(-1)
      if (before !== undefined) {
        expect(differences(read(screenAtMs(recording, before), recording.rows), expected), `moment ${index + 1} a frame earlier`).not.toEqual([])
      }
    }
  })

  it("come in the order they are listed, each on a frame of its own", () => {
    const times = MOMENTS.map((moment) => moment.at)
    expect(times[0]).toBe(0)
    expect(times.slice(1).every((at, i) => at > times[i])).toBe(true)
  })

  it("show the output of the agent that is selected", () => {
    for (const moment of MOMENTS) {
      const screen = screenAtMs(recording, moment.at)
      const first = Array.from(rowText(screen[OUTPUT_CUT.r0])).slice(OUTPUT_CUT.c0, OUTPUT_CUT.c1).join("").trim()
      expect(first).toBe(PROMPT[moment.focused])
    }
  })

  it("end before the recording opens a diff, and the output the demo shows is the agent's last words", () => {
    expect(MOMENTS.at(-1)!.at).toBeLessThan(DIFF_AT)
    expect(STILL_AT).toBeLessThan(DIFF_AT)
    const screen = screenAtMs(recording, STILL_AT)
    const pane = [...Array(OUTPUT_CUT.r1 - OUTPUT_CUT.r0).keys()].map((i) => rowText(screen[OUTPUT_CUT.r0 + i])).join("\n")
    expect(pane).toContain("One lookup per login now")
    expect(read(screenAtMs(recording, DIFF_AT), recording.rows).centreTitle).toContain("Diff")
    expect(read(screenAtMs(recording, DIFF_AT - 1), recording.rows).centreTitle).not.toContain("Diff")
  })

  it("name the project the web UI's header shows for the selected agent", () => {
    for (const moment of MOMENTS) {
      const spine = spineAt(moment)
      const session = spine.sessions.find((s) => s.id === moment.focused)!
      const project = spine.projects.find((p) => "project_id" in session.workspace && p.id === session.workspace.project_id)!
      expect(read(screenAtMs(recording, moment.at), recording.rows).project).toBe(project.name)
    }
  })
})

describe("the cuts of the recording the web UI and the phone show", () => {
  it.each([
    ["the web UI's", OUTPUT_CUT, true],
    ["the phone's", PHONE_OUTPUT_CUT, false],
  ] as const)("%s output sits inside the centre pane's border", (_, cut, whole) => {
    expect(cutProblem(recording, cut, whole, 0)).toBeNull()
    expect(cutProblem(recording, cut, whole, STILL_AT)).toBeNull()
  })

  it("is refused once the pane has moved", () => {
    // Every row one cell wider on the left pushes the pane one column right.
    const wider: Tour = {
      ...recording,
      frames: recording.frames.map(([delay, rows, cursor]) => [
        delay,
        rows.map(([row, runs]) => [row, [runs[0], ` ${runs[1] as string}`, ...runs.slice(2)]] as [number, Runs]),
        cursor,
      ]),
    }
    expect(cutProblem(wider, OUTPUT_CUT, true, 0)).toMatch(/corner|border/)
  })
})

describe("a recording that is made again", () => {
  const expectations = MOMENTS.map(expectationOf)

  it("moves the moments with its timing", () => {
    const slower: Tour = {
      ...recording,
      frames: recording.frames.map(([delay, rows, cursor], i) => [i === 100 ? delay + 500 : delay, rows, cursor]),
    }
    const before = momentTimes(recording, expectations)
    const after = momentTimes(slower, expectations)
    const frames = frameTimes(recording)
    for (const [i, at] of before.entries()) expect(after[i]).toBe(at >= frames[100] ? at + 500 : at)
    expect(after).not.toEqual(before)
  })

  it("is refused when it no longer shows an agent needing the person", () => {
    expect(() => momentTimes(edited(recording, "Needs you", "Waiting"), expectations)).toThrow(/never shows moment 3/)
  })

  it("is refused when the agent it follows is called something else", () => {
    expect(() => momentTimes(edited(recording, "login-redirect", "login-loop"), expectations)).toThrow(/moment 1 .*login-redirect/)
  })

  it("is refused when its changes list stops showing the files", () => {
    expect(() => momentTimes(edited(recording, "tests/redirect.rs", "tests/other.rs"), expectations)).toThrow(/moment 7 .*changes list shows/)
  })

  it("is refused when no diff ever opens", () => {
    expect(() => diffOpensAt(edited(recording, "Diff", "Chat"), 0)).toThrow(/never opens a diff/)
  })
})
