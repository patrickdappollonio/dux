// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest"
import { cleanup, render, within } from "@testing-library/react"
import { readFileSync } from "node:fs"
import { dirname, resolve } from "node:path"
import { fileURLToPath } from "node:url"

import { BUTTON_PURPOSES, BUTTON_SIZES } from "@/components/ui/action-button"
import { takesSpaceInText } from "@/components/ui/linkTextSpaceGuard"
import { ButtonGallery } from "@/gallery/ButtonGallery"
import { STATES } from "@/gallery/states"
import { sourceFilesUnder } from "@/test/sourceFiles"

afterEach(() => cleanup())

const webDir = `${resolve(dirname(fileURLToPath(import.meta.url)), "../..")}/`
const tokens = (el: Element) => el.className.split(/\s+/).filter(Boolean)

describe("the button sample page", () => {
  it("draws every purpose at every size in every state that applies", () => {
    expect(STATES).toContain("loading")
    const { container } = render(<ButtonGallery />)
    for (const purpose of BUTTON_PURPOSES) {
      const section = container.querySelector(`[data-purpose="${purpose}"]`) as HTMLElement
      for (const size of BUTTON_SIZES) {
        const rows = section.querySelectorAll(`tr[data-size="${size}"]`)
        expect(rows, `${purpose} ${size}`).toHaveLength(purpose === "link" ? 1 : 2)
        for (const row of rows) {
          for (const state of STATES) {
            const cell = row.querySelector(`[data-state="${state}"]`) as HTMLElement
            const buttons =
              purpose === "link" ? within(cell).queryAllByRole("link") : within(cell).queryAllByRole("button")
            const applies = state !== "open" || purpose === "standard" || purpose === "quiet"
            expect(buttons, `${purpose} ${size} ${state}`).toHaveLength(applies ? 1 : 0)
            if (applies) {
              if (purpose === "link") {
                expect(buttons[0].getAttribute("aria-disabled"), `${purpose} ${size} ${state}`).toBe(
                  state === "disabled" || state === "loading" ? "true" : null,
                )
              } else {
                expect((buttons[0] as HTMLButtonElement).disabled, `${purpose} ${size} ${state}`).toBe(
                  state === "disabled",
                )
              }
            }
            if (state === "open" && applies) expect(buttons[0].getAttribute("aria-haspopup")).toBe("menu")
            if (applies) {
              expect(buttons[0].getAttribute("aria-busy"), `${purpose} ${size} ${state}`).toBe(
                state === "loading" ? "true" : null,
              )
              expect(
                buttons[0].querySelector('[class*="animate-spin"]') !== null,
                `${purpose} ${size} ${state} spinner`,
              ).toBe(state === "loading")
            }
          }
        }
      }
    }
  })

  it("draws an in-text link with an address and an icon, and both standalone link kinds", () => {
    const { container } = render(<ButtonGallery />)
    const line = container.querySelector("[data-link-line]") as HTMLElement
    expect(line.tagName).toBe("P")
    const link = within(line).getByRole("link", { name: "the docs" })
    const withIcon = within(line).getByRole("link", { name: "the guide" })
    expect(link.getAttribute("href")).toBe("https://example.com/docs")
    expect(withIcon.querySelector("svg")).not.toBeNull()
    for (const inText of [link, withIcon]) {
      expect(tokens(inText).filter(takesSpaceInText), "in-text link takes no size").toEqual([])
    }
    const alone = container.querySelector("[data-link-standalone]") as HTMLElement
    // On its own row: no sentence around it, where its touch height would push
    // the sentence's lines apart on a phone.
    expect(alone.closest("p")).toBeNull()
    const rows = [...alone.children]
    expect(rows).toHaveLength(2)
    for (const row of rows) {
      expect(row.children, "one link to a row").toHaveLength(1)
      expect(row.textContent, "nothing but the link on its row").toBe(row.firstElementChild?.textContent)
    }
    const standalone = within(alone).getByRole("link", { name: "Open the docs on its own" })
    const standaloneButton = within(alone).getByRole("button", { name: "Do something on its own" })
    expect(standaloneButton.getAttribute("href")).toBeNull()
    for (const onItsOwn of [standalone, standaloneButton]) {
      expect(tokens(onItsOwn)).toContain("max-md:min-h-10")
      expect(tokens(onItsOwn)).toContain("pointer-coarse:min-h-10")
    }
  })

  it("draws a disabled link with an address and says it is unavailable", () => {
    const { container } = render(<ButtonGallery />)
    const link = container.querySelector('[data-purpose="link"] [data-state="disabled"] a') as HTMLAnchorElement
    expect(link).not.toBeNull()
    expect(link.getAttribute("aria-disabled")).toBe("true")
    expect(link.getAttribute("href")).toBeNull()
  })

  it("leaves room below its last row so the last menu opens downward", () => {
    const { container } = render(<ButtonGallery />)
    const tail = container.querySelector("[data-gallery-tail]") as HTMLElement
    expect(tail).not.toBeNull()
    const main = tail.parentElement as HTMLElement
    const sections = [...main.querySelectorAll(":scope > section")]
    expect(sections.at(-1)?.nextElementSibling).toBe(tail)
    expect(tokens(tail).some((t) => /^(?:h|min-h)-/.test(t))).toBe(true)
  })

  it("says that the split button's disabled state covers both halves and loading closes its menu", () => {
    const { container } = render(<ButtonGallery />)
    for (const purpose of ["primary", "standard"]) {
      const section = container.querySelector(`[data-split="${purpose}"]`) as HTMLElement
      expect(section.textContent).toMatch(/disabled disables both halves/i)
      expect(section.textContent).toMatch(/loading is the main half's, and the arrow opens nothing/i)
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
        const loading = row.querySelector('[data-state="loading"]') as HTMLElement
        const main = within(loading).getByRole("button", { name: "New agent…" })
        expect(main.getAttribute("aria-busy"), `${purpose} ${size} loading`).toBe("true")
        expect(main.querySelector('[class*="animate-spin"]'), `${purpose} ${size} loading`).not.toBeNull()
        const arrow = within(loading).getByRole("button", { name: "More ways to start" }) as HTMLButtonElement
        expect(arrow.disabled, `${purpose} ${size} loading arrow`).toBe(true)
      }
    }
  })

  it("draws the icon group joined and alone at every size, with a half disabled in the disabled state", () => {
    const { container } = render(<ButtonGallery />)
    const section = container.querySelector("[data-icon-group]") as HTMLElement
    expect(section).not.toBeNull()
    for (const size of BUTTON_SIZES) {
      const rows = section.querySelectorAll(`tr[data-size="${size}"]`)
      expect(rows, size).toHaveLength(2)
      for (const [index, row] of [...rows].entries()) {
        const count = index === 0 ? 2 : 1
        for (const state of STATES) {
          const cell = row.querySelector(`[data-state="${state}"]`) as HTMLElement
          const buttons = within(cell).queryAllByRole("button") as HTMLButtonElement[]
          const applies = state !== "loading" && state !== "open"
          expect(buttons, `${size} ${count} ${state}`).toHaveLength(applies ? count : 0)
          if (!applies) continue
          expect(new Set(buttons.map((b) => b.closest('[role="group"]'))).size, `${size} ${state} one group`).toBe(1)
          expect(buttons.map((b) => b.disabled), `${size} ${count} ${state}`).toEqual(
            buttons.map((_, i) => state === "disabled" && i === count - 1),
          )
        }
      }
    }
  })

  it("draws each purpose without an icon at rest and loading side by side, so the loading one's growth shows", () => {
    const { container } = render(<ButtonGallery />)
    const section = container.querySelector("[data-no-icon-loading]") as HTMLElement
    expect(section).not.toBeNull()
    for (const purpose of BUTTON_PURPOSES) {
      const row = section.querySelector(`tr[data-purpose-row="${purpose}"]`) as HTMLElement
      const rest = row.querySelector('[data-state="rest"] [data-slot="button"]') as HTMLElement
      const loading = row.querySelector('[data-state="loading"] [data-slot="button"]') as HTMLElement
      for (const button of [rest, loading]) expect(button.querySelector("svg:not([class*='animate-spin'])"), purpose).toBeNull()
      expect(rest.getAttribute("aria-busy"), purpose).toBeNull()
      expect(loading.getAttribute("aria-busy"), purpose).toBe("true")
      expect(loading.querySelector('[class*="animate-spin"]'), purpose).not.toBeNull()
    }
  })

  it("draws every width choice in a cell narrower than its long label", () => {
    const { container } = render(<ButtonGallery />)
    const section = container.querySelector("[data-widths]") as HTMLElement
    expect(section).not.toBeNull()
    for (const width of ["fill", "stretch", "row", "rowWrap", "listRow"]) {
      const cell = section.querySelector(`[data-width="${width}"]`) as HTMLElement
      expect(cell, width).not.toBeNull()
      expect(tokens(cell).some((t) => /^w-\d+$/.test(t)), `${width} cell has a fixed width`).toBe(true)
      expect(within(cell).getAllByRole("button"), width).toHaveLength(1)
    }
    const words = (width: string) => section.querySelector(`[data-width="${width}"] button > span`) as HTMLElement
    expect(tokens(words("row"))).toContain("truncate")
    expect(tokens(words("rowWrap"))).not.toContain("truncate")
    const listRow = within(section.querySelector('[data-width="listRow"]') as HTMLElement).getByRole("button")
    expect(listRow.style.height).not.toBe("")
    expect(listRow.style.paddingLeft).not.toBe("")
  })

  it("draws a button that opens a menu and a corner button with its press area around it", () => {
    const { container } = render(<ButtonGallery />)
    const menus = within(container.querySelector("[data-opens-menu]") as HTMLElement).getAllByRole("button")
    expect(menus).toHaveLength(3)
    expect(menus.map((b) => b.getAttribute("aria-busy"))).toEqual([null, null, "true"])
    for (const button of menus) {
      expect(button.getAttribute("aria-haspopup")).toBe("menu")
      expect(button.lastElementChild?.getAttribute("data-icon")).toBe("inline-end")
    }
    const corner = within(container.querySelector("[data-around]") as HTMLElement).getByRole("button", { name: "Close" })
    expect(tokens(corner)).toContain("after:-inset-[7px]")
  })

  it("keeps each table in its own scroller so a phone page stays phone-wide", () => {
    const { container } = render(<ButtonGallery />)
    const tables = container.querySelectorAll("table")
    expect(tables).toHaveLength(10)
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
