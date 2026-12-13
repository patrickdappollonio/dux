// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest"
import { cleanup, fireEvent, render, screen } from "@testing-library/react"

import type { DuxState } from "@/lib/store"
import { chip } from "@/lib/prose"
import { installBootStubs } from "@/test/bootStubs"

let mockState: DuxState
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return { ...actual, useDux: () => mockState }
})

installBootStubs()
const { ProviderWarningIcon } = await import("./ProviderWarningIcon")
const { ProviderSelect } = await import("./ProviderSelect")

const SENTENCE = [
  "The command ",
  chip("gone-cli"),
  " is not installed or was not detected. Install it with: ",
  chip("brew install gone"),
  ".",
]

function seed() {
  mockState = {
    bootstrap: {
      available_providers: ["here", "gone"],
      provider_warnings: { gone: SENTENCE },
    },
  } as unknown as DuxState
}

afterEach(cleanup)

describe("ProviderWarningIcon", () => {
  it("shows the sentence in a tooltip on focus, with the command and hint as chips", async () => {
    seed()
    render(<ProviderWarningIcon provider="gone" />)
    const icon = screen.getByRole("img", {
      name: "The command gone-cli is not installed or was not detected. Install it with: brew install gone.",
    })
    fireEvent.focus(icon)
    await vi.waitFor(() =>
      expect(document.querySelector('[data-slot="tooltip-content"]')).not.toBeNull(),
    )
    const tip = document.querySelector('[data-slot="tooltip-content"]') as HTMLElement
    expect(tip.textContent).toContain("is not installed or was not detected")
    expect([...tip.querySelectorAll("code")].map((c) => c.textContent)).toEqual([
      "gone-cli",
      "brew install gone",
    ])
  })

  it("draws nothing for a provider whose command was found", () => {
    seed()
    const { container } = render(<ProviderWarningIcon provider="here" />)
    expect(container.textContent).toBe("")
    expect(container.querySelector("svg")).toBeNull()
  })

  it("keeps the provider selectable in the picker and marks only the missing one", async () => {
    seed()
    const onChange = vi.fn()
    render(<ProviderSelect provider="here" onChange={onChange} />)
    fireEvent.click(screen.getByRole("combobox", { name: "Provider" }))
    const gone = await screen.findByRole("option", { name: /gone/ })
    const here = await screen.findByRole("option", { name: /here/ })
    expect(gone.querySelector('[role="img"]')).not.toBeNull()
    expect(here.querySelector('[role="img"]')).toBeNull()
    fireEvent.pointerDown(gone, { pointerType: "mouse" })
    fireEvent.click(gone)
    await vi.waitFor(() => expect(onChange).toHaveBeenCalledWith("gone"))
  })
})
