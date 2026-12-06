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
import { takesSpaceInText } from "@/components/ui/linkTextSpaceGuard"

afterEach(() => cleanup())

// Class tokens with no variant prefix: what the button looks like at rest,
// before a hover, a focus, a press or a layout changes it.
const atRest = (el: Element) => el.className.split(/\s+/).filter((t) => t !== "" && !t.includes(":"))
const tokens = (el: Element) => el.className.split(/\s+/).filter(Boolean)

describe("ActionButton", () => {
  it.each(BUTTON_PURPOSES)("names a %s button by its words and runs its action", (purpose) => {
    const press = vi.fn()
    render(
      purpose === "link" ? (
        <ActionButton purpose="link" linkIn="standalone" icon={Trash2} onClick={press}>
          Remove the folder
        </ActionButton>
      ) : (
        <ActionButton purpose={purpose} icon={Trash2} onClick={press}>
          Remove the folder
        </ActionButton>
      ),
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
      <ActionButton purpose="link" linkIn="text" href="https://example.com/docs">
        Open the docs
      </ActionButton>,
    )
    const link = screen.getByRole("link", { name: "Open the docs" })
    expect(link.tagName).toBe("A")
    expect(link.getAttribute("href")).toBe("https://example.com/docs")
    cleanup()
    render(<ActionButton purpose="link" linkIn="standalone">Open the docs</ActionButton>)
    expect(screen.getByRole("button", { name: "Open the docs" }).tagName).toBe("BUTTON")
  })

  it("runs a standalone link's key and auxiliary-click handlers when it has no address", () => {
    const key = vi.fn()
    const aux = vi.fn()
    render(
      <ActionButton purpose="link" linkIn="standalone" onKeyDown={key} onAuxClick={aux}>
        Do something
      </ActionButton>,
    )
    const button = screen.getByRole("button", { name: "Do something" })
    fireEvent.keyDown(button, { key: "Enter" })
    button.dispatchEvent(new MouseEvent("auxclick", { bubbles: true, cancelable: true, button: 1 }))
    expect(key).toHaveBeenCalledTimes(1)
    expect(aux).toHaveBeenCalledTimes(1)
  })

  it("cannot follow a disabled link by any means, looks disabled and says so", () => {
    const press = vi.fn()
    render(
      <ActionButton purpose="link" linkIn="standalone" href="https://example.com/docs" disabled onClick={press}>
        Open the docs
      </ActionButton>,
    )
    const link = screen.getByRole("link", { name: "Open the docs" })
    expect(link.getAttribute("aria-disabled")).toBe("true")
    expect(link.getAttribute("href")).toBeNull()
    expect(link.getAttribute("tabindex")).toBe("-1")
    expect(tokens(link)).toContain("opacity-50")
    expect(tokens(link), "the app's pointer rule is unlayered, so this one must win").toContain(
      "cursor-not-allowed!",
    )
    fireEvent.click(link)
    expect(press).not.toHaveBeenCalled()
    const middle = new MouseEvent("auxclick", { bubbles: true, cancelable: true, button: 1 })
    expect(link.dispatchEvent(middle)).toBe(false)
    expect(middle.defaultPrevented).toBe(true)
    const enter = new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true })
    expect(link.dispatchEvent(enter)).toBe(false)
  })

  it("opens a link in a new tab when the caller asks for one", () => {
    render(
      <ActionButton purpose="link" linkIn="text" href="https://example.com/docs" newTab>
        Open the docs
      </ActionButton>,
    )
    const link = screen.getByRole("link", { name: "Open the docs" })
    expect(link.getAttribute("target")).toBe("_blank")
    expect(link.getAttribute("rel")).toBe("noopener noreferrer")
    cleanup()
    render(
      <ActionButton purpose="link" linkIn="text" href="https://example.com/docs">
        Open the docs
      </ActionButton>,
    )
    const sameTab = screen.getByRole("link", { name: "Open the docs" })
    expect(sameTab.getAttribute("target")).toBeNull()
    expect(sameTab.getAttribute("rel")).toBeNull()
  })

  it("recognises every way an in-text link could take a line of its own", () => {
    const takesSpace = [
      "p-1", "px-2", "py-1", "pt-1", "pr-1", "pb-1", "pl-1", "ps-1", "pe-1",
      "m-1", "mx-2", "my-1", "mt-1", "mr-1", "mb-1", "ml-1", "ms-1", "me-1",
      "max-md:py-2", "pointer-coarse:py-3", "h-8", "min-h-11", "size-8",
      "inline-flex", "inline-block", "flex", "leading-8",
    ]
    const keepsItsLine = [
      "inline", "leading-[inherit]", "underline", "text-primary",
      "align-[-0.125em]", "hover:decoration-2", "[&_svg]:pointer-events-none",
      "[&_svg:not([class*='size-'])]:size-4",
    ]
    expect(takesSpace.filter(takesSpaceInText)).toEqual(takesSpace)
    expect(keepsItsLine.filter(takesSpaceInText)).toEqual([])
  })

  it("separates an in-text link's icon from its words with a word's space", () => {
    render(
      <p>
        Read <ActionButton purpose="link" linkIn="text" href="https://example.com/docs" icon={FolderOpen}>the guide</ActionButton> now.
      </p>,
    )
    const link = screen.getByRole("link", { name: "the guide" })
    expect(link.textContent).toBe(" the guide")
  })

  it("keeps an in-text link on its line with or without an icon", () => {
    for (const Icon of [undefined, FolderOpen]) {
      render(
        <p>
          Read <ActionButton purpose="link" linkIn="text" href="https://example.com/docs" icon={Icon}>the docs</ActionButton> now.
        </p>,
      )
      const link = screen.getByRole("link", { name: "the docs" })
      const found = tokens(link)
      expect(found.filter(takesSpaceInText), Icon ? "icon" : "no icon").toEqual([])
      expect(found).toContain("leading-[inherit]")
      expect(link.querySelector("svg") !== null).toBe(Icon !== undefined)
      cleanup()
    }
  })

  it("keeps a standalone link at the touch floor", () => {
    render(
      <ActionButton purpose="link" linkIn="standalone" href="https://example.com/docs">
        Open the docs
      </ActionButton>,
    )
    const link = tokens(screen.getByRole("link", { name: "Open the docs" }))
    expect(link).toContain("max-md:min-h-11")
    expect(link).toContain("pointer-coarse:min-h-11")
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
      render(
        purpose === "link" ? (
          <ActionButton purpose="link" linkIn="standalone">Go</ActionButton>
        ) : (
          <ActionButton purpose={purpose}>Go</ActionButton>
        ),
      )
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
          purpose === "link" ? (
            <ActionButton purpose="link" linkIn="standalone" size={size}>
              Words
            </ActionButton>
          ) : (
            <>
              <ActionButton purpose={purpose} size={size}>
                Words
              </ActionButton>
              <ActionButton purpose={purpose} size={size} icon={X} iconOnly>
                Icon
              </ActionButton>
            </>
          ),
        )
        const classes = (name: string) => tokens(screen.getByRole("button", { name }))
        for (const floor of ["max-md:min-h-11", "pointer-coarse:min-h-11"]) {
          expect(classes("Words"), `${purpose} ${size}`).toContain(floor)
        }
        if (purpose !== "link") {
          for (const floor of ["max-md:min-w-11", "pointer-coarse:min-w-11"]) {
            expect(classes("Icon"), `${purpose} ${size}`).toContain(floor)
          }
        }
        cleanup()
      }
    }
  })

  // A transparent border around a fill clipped to the padding paints the fill
  // 2px shorter than an outlined button's border box beside it.
  it("paints a filled button's fill under its border, at every size", () => {
    for (const purpose of ["primary", "danger"] as const) {
      for (const size of BUTTON_SIZES) {
        for (const iconOnly of [false, true]) {
          render(
            iconOnly ? (
              <ActionButton purpose={purpose} size={size} icon={X} iconOnly>
                Go
              </ActionButton>
            ) : (
              <ActionButton purpose={purpose} size={size}>
                Go
              </ActionButton>
            ),
          )
          const found = atRest(screen.getByRole("button", { name: "Go" }))
          expect(found, `${purpose} ${size}`).toContain("bg-clip-border")
          expect(found, `${purpose} ${size}`).not.toContain("bg-clip-padding")
          cleanup()
        }
      }
    }
  })

  // The looks the purposes take over: a screen moved onto the family keeps how
  // it looks on a computer, so screens can move one at a time; a filled one's
  // fill now reaches under its border.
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
      tokens(screen.getByRole("button", { name }))
        .filter((t) => !t.startsWith("max-md:") && !t.startsWith("pointer-coarse:") && !t.startsWith("bg-clip-"))
        .sort()
    expect(computer("New")).toEqual(computer("Old"))
  })
})
