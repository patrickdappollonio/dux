// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest"
import { cleanup, render, within } from "@testing-library/react"
import { readFileSync } from "node:fs"
import { dirname, resolve } from "node:path"
import { fileURLToPath } from "node:url"

import { BUTTON_PURPOSES, BUTTON_SIZES } from "@/components/ui/action-button"
import { ButtonGallery } from "@/gallery/ButtonGallery"
import { STATES } from "@/gallery/states"
import { sourceFilesUnder } from "@/test/sourceFiles"

afterEach(() => cleanup())

const webDir = `${resolve(dirname(fileURLToPath(import.meta.url)), "../..")}/`

describe("the button sample page", () => {
  it("draws every purpose at every size in every state that applies", () => {
    const { container } = render(<ButtonGallery />)
    for (const purpose of BUTTON_PURPOSES) {
      const section = container.querySelector(`[data-purpose="${purpose}"]`) as HTMLElement
      for (const size of BUTTON_SIZES) {
        const rows = section.querySelectorAll(`tr[data-size="${size}"]`)
        expect(rows, `${purpose} ${size}`).toHaveLength(purpose === "link" ? 1 : 2)
        for (const row of rows) {
          for (const state of STATES) {
            const cell = row.querySelector(`[data-state="${state}"]`) as HTMLElement
            const buttons = within(cell).queryAllByRole("button")
            const applies = state !== "open" || purpose === "standard" || purpose === "quiet"
            expect(buttons, `${purpose} ${size} ${state}`).toHaveLength(applies ? 1 : 0)
            if (applies) expect(buttons[0].hasAttribute("disabled"), `${purpose} ${size} ${state}`).toBe(state === "disabled")
            if (state === "open" && applies) expect(buttons[0].getAttribute("aria-haspopup")).toBe("menu")
          }
        }
      }
    }
  })

  it("draws a link with an address and one without inside a line of text", () => {
    const { container } = render(<ButtonGallery />)
    const line = container.querySelector("[data-link-line]") as HTMLElement
    expect(line.tagName).toBe("P")
    const link = within(line).getByRole("link", { name: "the docs" })
    const button = within(line).getByRole("button", { name: "the notes" })
    expect(link.getAttribute("href")).toBe("https://example.com/docs")
    expect(button.getAttribute("href")).toBeNull()
    expect(link.className.split(/\s+/), "the address adds no fixed height").not.toContain("h-8")
  })

  it("says that the split button's disabled state covers both halves", () => {
    const { container } = render(<ButtonGallery />)
    for (const purpose of ["primary", "standard"]) {
      const section = container.querySelector(`[data-split="${purpose}"]`) as HTMLElement
      expect(section.textContent).toMatch(/disabled disables both halves/i)
    }
  })

  it("draws the split button in both its purposes at every size, with its arrow and disabled state", () => {
    const { container } = render(<ButtonGallery />)
    for (const purpose of ["primary", "standard"]) {
      const section = container.querySelector(`[data-split="${purpose}"]`) as HTMLElement
      for (const size of BUTTON_SIZES) {
        const row = section.querySelector(`tr[data-size="${size}"]`) as HTMLElement
        const open = row.querySelector('[data-state="open"]') as HTMLElement
        expect(within(open).getByRole("button", { name: "New agent…" })).toBeTruthy()
        expect(within(open).getByRole("button", { name: "More ways to start" }).getAttribute("aria-haspopup")).toBe("menu")
        const disabled = within(row.querySelector('[data-state="disabled"]') as HTMLElement).getAllByRole("button")
        expect(disabled, `${purpose} ${size} disabled`).toHaveLength(2)
        for (const half of disabled) expect((half as HTMLButtonElement).disabled, `${purpose} ${size} disabled`).toBe(true)
      }
    }
  })

  it("keeps each table in its own scroller so a phone page stays phone-wide", () => {
    const { container } = render(<ButtonGallery />)
    const tables = container.querySelectorAll("table")
    expect(tables).toHaveLength(7)
    for (const table of tables) {
      expect(table.parentElement?.className.split(/\s+/)).toContain("overflow-x-auto")
    }
  })

  // The shipped app is built from index.html alone, and nothing it loads
  // reaches the sample page.
  it("is no part of the shipped app", () => {
    const config = readFileSync(`${webDir}vite.config.ts`, "utf8")
    expect(config).not.toMatch(/buttons\.html|rollupOptions[\s\S]*input|rolldownOptions[\s\S]*input/)
    expect(readFileSync(`${webDir}index.html`, "utf8")).not.toContain("gallery")
    const importers = sourceFilesUnder(`${webDir}src`, ["gallery"]).filter((file) =>
      /from\s+["'](?:@\/gallery|\.{1,2}\/(?:\.\.\/)*gallery)/.test(readFileSync(file, "utf8")),
    )
    expect(importers).toEqual([])
  })
})
