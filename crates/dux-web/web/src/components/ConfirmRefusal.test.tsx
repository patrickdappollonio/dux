// @vitest-environment jsdom
import { cleanup, render, screen } from "@testing-library/react"
import { afterEach, describe, expect, it } from "vitest"

import { ConfirmRefusal } from "@/components/ConfirmRefusal"
import { chip } from "@/lib/prose"

afterEach(cleanup)

describe("ConfirmRefusal", () => {
  it("says dux's refusal in a block with a hidden icon, its names as chips", () => {
    render(<ConfirmRefusal refusal={[chip("/repos/demo-api"), " is already registered as a project."]} />)
    const alert = screen.getByRole("alert")
    expect(alert.textContent).toBe("/repos/demo-api is already registered as a project.")
    expect(alert.querySelector("code")?.textContent).toBe("/repos/demo-api")
    expect(alert.querySelector("svg")?.getAttribute("aria-hidden")).toBe("true")
  })
})
