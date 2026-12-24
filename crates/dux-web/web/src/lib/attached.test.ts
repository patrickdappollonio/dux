import { describe, expect, it } from "vitest"

import { attachedEntries, attachedEntryProse } from "./attached"
import { proseText } from "./prose"
import { goneTerminalName, leftRunningProse } from "./store"
import type { ClosingTerminalView, SessionView, TerminalView } from "./types"

const blocker = (id: string) => ({
  device: null,
  surface: "browser" as const,
  address: null,
  verified: true,
  driving: true,
  key: "k",
  target: { kind: "terminal" as const, id, agent: null },
})

describe("a terminal in the list of who is attached", () => {
  const spine = {
    sessions: [] as SessionView[],
    terminals: [{ id: "t1", label: "Terminal 1" }] as TerminalView[],
    closing_terminals: [{ id: "t2", label: "Terminal 2" }] as ClosingTerminalView[],
  }

  it("is named by its label while it is open or closing, and by its id with the word terminal once it is gone", () => {
    const said = attachedEntries(
      [blocker("t1"), blocker("t2"), blocker("t9")],
      spine,
    ).map((entry) => proseText(attachedEntryProse(entry)))
    expect(said).toEqual([
      "a browser, typing in Terminal 1",
      "a browser, typing in Terminal 2",
      "a browser, typing in terminal t9",
    ])
  })
})

describe("a terminal that is left running", () => {
  const spine = { closing_terminals: [{ id: "t2", label: "Terminal 2" }] as ClosingTerminalView[] }

  it("is named by its label while it is closing, and by its id with the word terminal once it is gone", () => {
    const part = (id: string) => ({
      kind: "terminal" as const,
      id,
      ...goneTerminalName(spine, id),
      terminals: 0,
      device: null,
      block: "other" as const,
      said: "Refused.",
    })
    expect(proseText(leftRunningProse([part("t2")]))).toBe(
      "Left running: Terminal 2. Refused.",
    )
    expect(proseText(leftRunningProse([part("t9")]))).toBe(
      "Left running: terminal t9. Refused.",
    )
  })
})
