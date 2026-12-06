// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest"
import { cleanup, fireEvent, render, screen } from "@testing-library/react"
import { FolderOpen, Trash2, X } from "lucide-react"

import {
  ActionButton,
  BUTTON_PURPOSES,
  BUTTON_SIZES,
  type ButtonPurpose,
} from "@/components/ui/action-button"
import { Button } from "@/components/ui/button"

afterEach(() => cleanup())

// Class tokens with no variant prefix: what the button looks like at rest,
// before a hover, a focus, a press or a layout changes it.
const atRest = (el: Element) => el.className.split(/\s+/).filter((t) => t !== "" && !t.includes(":"))

describe("ActionButton", () => {
  it.each(BUTTON_PURPOSES)("names a %s button by its words and runs its action", (purpose) => {
    const press = vi.fn()
    render(
      <ActionButton purpose={purpose} icon={Trash2} onClick={press}>
        Remove the folder
      </ActionButton>,
    )
    const button = screen.getByRole("button", { name: "Remove the folder" })
    expect(button.textContent).toBe("Remove the folder")
    fireEvent.click(button)
    expect(press).toHaveBeenCalledTimes(1)
  })

  it("names an icon-only button by its words without showing them", () => {
    render(
      <ActionButton purpose="quiet" icon={X} iconOnly>
        Close
      </ActionButton>,
    )
    const button = screen.getByRole("button", { name: "Close" })
    expect(button.textContent).toBe("")
    expect(button.querySelector("svg")).not.toBeNull()
  })

  it("takes no press while disabled", () => {
    const press = vi.fn()
    render(
      <ActionButton purpose="standard" disabled onClick={press}>
        Save
      </ActionButton>,
    )
    fireEvent.click(screen.getByRole("button", { name: "Save" }))
    expect(press).not.toHaveBeenCalled()
  })

  it("is a real link when the link purpose has an address, and a button without one", () => {
    render(
      <ActionButton purpose="link" href="https://example.com/docs">
        Open the docs
      </ActionButton>,
    )
    const link = screen.getByRole("link", { name: "Open the docs" })
    expect(link.tagName).toBe("A")
    expect(link.getAttribute("href")).toBe("https://example.com/docs")
    cleanup()
    render(<ActionButton purpose="link">Open the docs</ActionButton>)
    expect(screen.getByRole("button", { name: "Open the docs" }).tagName).toBe("BUTTON")
  })

  it("does not navigate from a disabled link and says so to a screen reader", () => {
    const press = vi.fn()
    render(
      <ActionButton purpose="link" href="https://example.com/docs" disabled onClick={press}>
        Open the docs
      </ActionButton>,
    )
    const link = screen.getByRole("link", { name: "Open the docs" })
    expect(link.getAttribute("aria-disabled")).toBe("true")
    expect(fireEvent.click(link)).toBe(false)
    expect(press).not.toHaveBeenCalled()
  })

  it("opens a link in a new tab when the caller asks for one", () => {
    render(
      <ActionButton purpose="link" href="https://example.com/docs" newTab>
        Open the docs
      </ActionButton>,
    )
    const link = screen.getByRole("link", { name: "Open the docs" })
    expect(link.getAttribute("target")).toBe("_blank")
    expect(link.getAttribute("rel")).toBe("noopener noreferrer")
    cleanup()
    render(
      <ActionButton purpose="link" href="https://example.com/docs">
        Open the docs
      </ActionButton>,
    )
    const sameTab = screen.getByRole("link", { name: "Open the docs" })
    expect(sameTab.getAttribute("target")).toBeNull()
    expect(sameTab.getAttribute("rel")).toBeNull()
  })

  it("keeps a link on the line it sits in, with or without an address", () => {
    const tokensFor = (href: string | undefined) => {
      render(
        <p>
          Read <ActionButton purpose="link" href={href}>the docs</ActionButton> now.
        </p>,
      )
      const link = screen.getByRole(href === undefined ? "button" : "link", { name: "the docs" })
      const tokens = link.className.split(/\s+/)
      cleanup()
      return tokens
    }
    const without = tokensFor(undefined)
    const withAddress = tokensFor("https://example.com/docs")
    expect(withAddress.sort()).toEqual(without.sort())
    for (const tokens of [without, withAddress]) {
      expect(tokens).toContain("h-auto")
      expect(tokens).toContain("leading-[inherit]")
      expect(tokens.filter((t) => /^h-(?!auto$)/.test(t)), "fixed height").toEqual([])
      expect(
        tokens.filter((t) => /^(?:px|pl|pr)-/.test(t) && !/^p[xlr]-0$/.test(t)),
        "side padding",
      ).toEqual([])
    }
  })

  // An old screen's leading icon switches on the button's tighter left padding;
  // the family must draw the same markup, padding included, so a move is pixel-free.
  it("draws the same markup as an old button with a leading icon", () => {
    render(
      <Button variant="outline" size="sm">
        <FolderOpen data-icon="inline-start" />
        Browse…
      </Button>,
    )
    const old = document.body.innerHTML
    cleanup()
    render(
      <ActionButton purpose="standard" size="sm" icon={FolderOpen}>
        Browse…
      </ActionButton>,
    )
    const next = document.body.innerHTML.replace(/ (?:max-md:min-h-11|pointer-coarse:min-h-11)/g, "")
    expect(next).toBe(old)
  })

  it("underlines a link at rest, and nothing else", () => {
    for (const purpose of BUTTON_PURPOSES) {
      render(<ActionButton purpose={purpose}>Go</ActionButton>)
      const underlined = atRest(screen.getByRole("button", { name: "Go" })).includes("underline")
      expect(underlined, purpose).toBe(purpose === "link")
      cleanup()
    }
  })

  // On a phone and under a finger every button, icon-only ones in both
  // directions, is at least 44px whatever size a screen asks for.
  it("keeps every purpose and size at the touch floor on a phone and under a finger", () => {
    for (const purpose of BUTTON_PURPOSES) {
      for (const size of BUTTON_SIZES) {
        render(
          <>
            <ActionButton purpose={purpose} size={size}>
              Words
            </ActionButton>
            {purpose === "link" ? null : (
              <ActionButton purpose={purpose} size={size} icon={X} iconOnly>
                Icon
              </ActionButton>
            )}
          </>,
        )
        const tokens = (name: string) => screen.getByRole("button", { name }).className.split(/\s+/)
        for (const floor of ["max-md:min-h-11", "pointer-coarse:min-h-11"]) {
          expect(tokens("Words"), `${purpose} ${size}`).toContain(floor)
        }
        if (purpose !== "link") {
          for (const floor of ["max-md:min-w-11", "pointer-coarse:min-w-11"]) {
            expect(tokens("Icon"), `${purpose} ${size}`).toContain(floor)
          }
        }
        cleanup()
      }
    }
  })

  // The looks the purposes take over: a screen moved onto the family keeps how
  // it looks on a computer, so screens can move one at a time.
  it.each([
    ["primary", "default"],
    ["standard", "outline"],
    ["quiet", "ghost"],
    ["danger", "destructive"],
  ] as const)("draws %s with the %s look on a computer", (purpose: ButtonPurpose, variant) => {
    render(
      <>
        <ActionButton purpose={purpose} size="sm">
          New
        </ActionButton>
        <Button variant={variant} size="sm">
          Old
        </Button>
      </>,
    )
    const computer = (name: string) =>
      screen
        .getByRole("button", { name })
        .className.split(/\s+/)
        .filter((t) => !t.startsWith("max-md:") && !t.startsWith("pointer-coarse:"))
        .sort()
    expect(computer("New")).toEqual(computer("Old"))
  })
})
