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

// Anything a keyboard can land on or a pointer can press: nothing of the kind
// may sit inside another control.
const INTERACTIVE = '[tabindex]:not([tabindex="-1"]), a[href], button, input, select, textarea'

async function tooltipText(): Promise<string> {
  await vi.waitFor(() =>
    expect(document.querySelector('[data-slot="tooltip-content"]')).not.toBeNull(),
  )
  return (document.querySelector('[data-slot="tooltip-content"]') as HTMLElement).textContent ?? ""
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

describe("the warning inside a control that has its own action", () => {
  async function openPicker(provider = "here") {
    seed()
    const onChange = vi.fn()
    render(<ProviderSelect provider={provider} onChange={onChange} />)
    fireEvent.click(screen.getByRole("combobox", { name: "Provider" }))
    return { onChange, option: await screen.findByRole("option", { name: /gone/ }) }
  }

  it("is plain decoration in a picker option: no tab stop and no control nested in it", async () => {
    const { option } = await openPicker()
    expect(option.querySelector('[role="img"]')).not.toBeNull()
    expect(option.querySelector(INTERACTIVE)).toBeNull()
  })

  it("reads the warning on a click and never chooses the provider", async () => {
    const { onChange, option } = await openPicker()
    fireEvent.pointerDown(option, { pointerType: "mouse" })
    fireEvent.click(option.querySelector('[role="img"]') as HTMLElement)
    expect(await tooltipText()).toContain("is not installed or was not detected")
    expect(onChange).not.toHaveBeenCalled()
  })

  it("shows the warning to a keyboard on the option itself", async () => {
    const { option } = await openPicker()
    fireEvent.focus(option)
    expect(await tooltipText()).toContain("is not installed or was not detected")
  })

  it("says nothing when a keyboard reaches an option whose command was found", async () => {
    seed()
    render(<ProviderSelect provider="gone" onChange={() => {}} />)
    fireEvent.click(screen.getByRole("combobox", { name: "Provider" }))
    fireEvent.focus(await screen.findByRole("option", { name: /here/ }))
    await new Promise((resolve) => setTimeout(resolve, 50))
    expect(document.querySelector('[data-slot="tooltip-content"]')).toBeNull()
  })

  it("keeps the trigger a single control: a click on its icon reads, and does not open the list", async () => {
    seed()
    render(<ProviderSelect provider="gone" onChange={() => {}} />)
    const trigger = screen.getByRole("combobox", { name: "Provider" })
    expect(trigger.querySelector(INTERACTIVE)).toBeNull()
    fireEvent.click(trigger.querySelector('[role="img"]') as HTMLElement)
    expect(await tooltipText()).toContain("is not installed or was not detected")
    expect(trigger.getAttribute("aria-expanded")).toBe("false")
  })

  it("shows the warning to a keyboard on the trigger", async () => {
    seed()
    render(<ProviderSelect provider="gone" onChange={() => {}} />)
    fireEvent.focus(screen.getByRole("combobox", { name: "Provider" }))
    expect(await tooltipText()).toContain("is not installed or was not detected")
  })
})
