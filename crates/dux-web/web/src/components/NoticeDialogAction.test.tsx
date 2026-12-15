// @vitest-environment jsdom
import { cleanup, render, screen } from "@testing-library/react"
import { afterEach, expect, it, vi } from "vitest"

// The one constant decides the look of a stand-alone dialog action; a notice's
// "dialog" action must follow it rather than name a look of its own.
vi.mock("@/components/modal/dialogAction", () => ({ DIALOG_ACTION_PURPOSE: "danger" }))

import { Notice } from "@/components/Notice"

afterEach(cleanup)

it("draws a notice's dialog action in the look DIALOG_ACTION_PURPOSE names", () => {
  render(
    <Notice shape="box" tone="warning" actions={[{ label: "Set aside", look: "dialog", onSelect: () => {} }]}>
      words
    </Notice>,
  )
  const danger = render(
    <Notice shape="box" tone="warning" actions={[{ label: "Plain danger", look: "danger", onSelect: () => {} }]}>
      words
    </Notice>,
  )
  const dialog = screen.getByRole("button", { name: "Set aside" })
  const reference = danger.getByRole("button", { name: "Plain danger" })
  expect(dialog.className).toBe(reference.className)
})
