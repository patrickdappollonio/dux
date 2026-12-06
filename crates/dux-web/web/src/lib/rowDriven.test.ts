import { describe, expect, it, vi } from "vitest"

import { FileDropApiError, uploadDroppedFile } from "./fileDropApi"
import { isRowDriven } from "./rowDriven"

vi.mock("./takeoverFlight", () => ({
  takeoverRefusalForRow: () => Promise.resolve("This agent is being taken over from here."),
}))

describe("isRowDriven", () => {
  it("goes by the reason the reader read, not by the status", () => {
    expect(isRowDriven(new FileDropApiError("Firefox drives it.", 409, "driven"))).toBe(true)
    expect(isRowDriven(new FileDropApiError("Locked.", 423, null))).toBe(false)
  })

  it("reads the take-over refusal the app makes up itself as driven", async () => {
    const err = await uploadDroppedFile(new File(["x"], "a.png"), {
      pty: "p1",
      row: "s1",
      conn: null,
    }).catch((e: unknown) => e)
    expect(isRowDriven(err)).toBe(true)
    expect((err as Error).message).toBe("This agent is being taken over from here.")
  })
})
