import { beforeEach, describe, expect, it, vi } from "vitest"

const claim = vi.fn<(hint: string) => Promise<boolean>>()
vi.mock("./hintsApi", () => ({ hintsApi: { claim: (hint: string) => claim(hint) } }))
const notifyInfo = vi.fn()
vi.mock("./notify", () => ({ notifyInfo: (...args: unknown[]) => notifyInfo(...args) }))

import {
  forgetHintsAskedThisPage,
  hintAskedThisPage,
  raiseTeachingHint,
} from "./teachingHints"

const settle = () => new Promise((resolve) => setTimeout(resolve, 0))

beforeEach(() => {
  forgetHintsAskedThisPage()
  claim.mockReset()
  notifyInfo.mockReset()
})

describe("raiseTeachingHint", () => {
  it("shows the hint when dux says it may", async () => {
    claim.mockResolvedValue(true)
    raiseTeachingHint("link_forward", "Hold Ctrl and click.")
    await settle()
    expect(claim).toHaveBeenCalledWith("link_forward")
    expect(notifyInfo).toHaveBeenCalledWith("Hold Ctrl and click.")
  })

  it("stays quiet once dux says the hint has shown enough", async () => {
    claim.mockResolvedValue(false)
    raiseTeachingHint("link_forward", "Hold Ctrl and click.")
    await settle()
    expect(notifyInfo).not.toHaveBeenCalled()
  })

  it("asks dux at most once per page load for each hint", async () => {
    claim.mockResolvedValue(true)
    raiseTeachingHint("link_forward", "link")
    raiseTeachingHint("link_forward", "link")
    raiseTeachingHint("mouse_capture", "mouse")
    await settle()
    expect(claim.mock.calls).toEqual([["link_forward"], ["mouse_capture"]])
    expect(notifyInfo.mock.calls).toEqual([["link"], ["mouse"]])
    expect(hintAskedThisPage("link_forward")).toBe(true)
    expect(hintAskedThisPage("theater_pill_grip")).toBe(false)
  })

  it("stays quiet when dux cannot be asked, and does not ask again this page", async () => {
    claim.mockRejectedValue(new Error("offline"))
    raiseTeachingHint("mouse_capture", "mouse")
    await settle()
    raiseTeachingHint("mouse_capture", "mouse")
    await settle()
    expect(claim).toHaveBeenCalledTimes(1)
    expect(notifyInfo).not.toHaveBeenCalled()
  })

  it("asks again after the page forgets what it asked", async () => {
    claim.mockResolvedValue(true)
    raiseTeachingHint("link_forward", "link")
    forgetHintsAskedThisPage()
    raiseTeachingHint("link_forward", "link")
    await settle()
    expect(claim).toHaveBeenCalledTimes(2)
  })
})
