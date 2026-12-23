import { describe, expect, it } from "vitest"

import { readStopProgramsAsk } from "./stopPrograms"

const target = {
  asked: { run: "r1", turn: 5 },
  project_id: "p1",
  folder: "/w/agent",
  delete_branch: false,
  maker_unknown: false,
  programs: [
    {
      pid: 12,
      start_time: "77",
      command: "npm exec",
      session: 10,
      session_start: "70",
      under: ["agent ", { name: "a", quoted: true }],
    },
  ],
}

describe("readStopProgramsAsk", () => {
  it("reads the question dux sends", () => {
    const read = readStopProgramsAsk({ kind: "stop_programs", target, question: ["Stop it?"] })
    expect(read?.target.programs[0]?.start_time).toBe("77")
  })

  it("is no question for another ask, a numeric start time, or no programs", () => {
    expect(readStopProgramsAsk({ kind: "review_copy", target, question: [] })).toBeNull()
    expect(
      readStopProgramsAsk({
        kind: "stop_programs",
        target: {
          ...target,
          programs: [{ pid: 12, start_time: 77, command: "x", session: 10, session_start: "70" }],
        },
        question: [],
      }),
    ).toBeNull()
    expect(
      readStopProgramsAsk({ kind: "stop_programs", target: { ...target, programs: [] }, question: [] }),
    ).toBeNull()
  })
})
