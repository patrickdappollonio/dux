// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest"
import { cleanup, fireEvent, render, screen } from "@testing-library/react"
import { FolderOpen, Plus } from "lucide-react"

import { ActionButton, BUTTON_SIZES } from "@/components/ui/action-button"
import { DropdownMenuContent, DropdownMenuItem } from "@/components/ui/dropdown-menu"
import { SplitButton, type SplitButtonPurpose } from "@/components/ui/split-button"

afterEach(() => cleanup())

const settle = () => new Promise((r) => setTimeout(r, 40))

function draw(purpose: SplitButtonPurpose, onMain = () => {}, onItem = () => {}) {
  render(
    <SplitButton
      purpose={purpose}
      icon={Plus}
      onClick={onMain}
      menuLabel="More ways to start"
      menu={
        <DropdownMenuContent>
          <DropdownMenuItem onClick={onItem}>
            <FolderOpen />
            Open a folder…
          </DropdownMenuItem>
        </DropdownMenuContent>
      }
    >
      New agent…
    </SplitButton>,
  )
  return {
    main: screen.getByRole("button", { name: "New agent…" }),
    more: screen.getByRole("button", { name: "More ways to start" }),
  }
}

describe.each(["primary", "standard"] as const)("SplitButton (%s)", (purpose) => {
  it("runs the main action from its main half and opens no menu", () => {
    const main = vi.fn()
    const halves = draw(purpose, main)
    fireEvent.click(halves.main)
    expect(main).toHaveBeenCalledTimes(1)
    expect(screen.queryByRole("menu")).toBeNull()
  })

  // Its two halves are already two buttons, as an icon group's are.
  it("draws the divider between its halves for the eye only", () => {
    draw(purpose)
    expect(screen.queryAllByRole("separator")).toEqual([])
    expect(document.querySelectorAll('[data-slot="button-group-separator"]')).toHaveLength(1)
  })

  // Base UI's jsdom run does not always turn aria-expanded true on an open
  // menu trigger (see AppMenu.test.tsx), so the open state is read from it.
  it("says its arrow opens a menu, and marks it open while it is", async () => {
    const { more } = draw(purpose)
    expect(more.getAttribute("aria-haspopup")).toBe("menu")
    expect(more.getAttribute("aria-expanded")).toBe("false")
    expect(more.hasAttribute("data-popup-open")).toBe(false)
    fireEvent.click(more)
    const menu = await screen.findByRole("menu")
    await settle()
    expect(more.hasAttribute("data-popup-open")).toBe(true)
    expect(more.getAttribute("aria-controls")).toBe(menu.id)
  })

  it("runs a further choice from its menu and not the main action", async () => {
    const main = vi.fn()
    const item = vi.fn()
    const { more } = draw(purpose, main, item)
    fireEvent.click(more)
    await screen.findByRole("menu")
    await settle()
    fireEvent.click(screen.getByRole("menuitem", { name: "Open a folder…" }))
    expect(item).toHaveBeenCalledTimes(1)
    expect(main).not.toHaveBeenCalled()
  })

  it("opens its menu from the keyboard", async () => {
    const { more } = draw(purpose)
    more.focus()
    fireEvent.keyDown(more, { key: "ArrowDown" })
    expect(await screen.findByRole("menu")).toBeTruthy()
  })

  it("disables both halves, says so to a screen reader, and opens no menu", async () => {
    const main = vi.fn()
    render(
      <SplitButton
        purpose={purpose}
        disabled
        onClick={main}
        menuLabel="More ways to start"
        menu={
          <DropdownMenuContent>
            <DropdownMenuItem>
              <FolderOpen />
              Open a folder…
            </DropdownMenuItem>
          </DropdownMenuContent>
        }
      >
        New agent…
      </SplitButton>,
    )
    const action = screen.getByRole("button", { name: "New agent…" })
    const more = screen.getByRole("button", { name: "More ways to start" })
    for (const half of [action, more]) {
      expect((half as HTMLButtonElement).disabled, "disabled half").toBe(true)
    }
    fireEvent.click(action)
    fireEvent.click(more)
    await settle()
    expect(main).not.toHaveBeenCalled()
    expect(screen.queryByRole("menu")).toBeNull()
  })

  it("shows loading on its main half, which keeps its focus, and opens no menu meanwhile", async () => {
    const main = vi.fn()
    const split = (loading: boolean) => (
      <SplitButton
        purpose={purpose}
        icon={Plus}
        loading={loading}
        onClick={main}
        menuLabel="More ways to start"
        menu={
          <DropdownMenuContent>
            <DropdownMenuItem>
              <FolderOpen />
              Open a folder…
            </DropdownMenuItem>
          </DropdownMenuContent>
        }
      >
        New agent…
      </SplitButton>
    )
    const { rerender } = render(split(false))
    const action = screen.getByRole("button", { name: "New agent…" })
    action.focus()
    rerender(split(true))
    expect(document.activeElement).toBe(action)
    expect(action.getAttribute("aria-busy")).toBe("true")
    expect(action.querySelectorAll("svg")).toHaveLength(1)
    expect(action.querySelector('[class*="animate-spin"]')).not.toBeNull()
    fireEvent.click(action)
    const more = screen.getByRole("button", { name: "More ways to start" })
    fireEvent.click(more)
    fireEvent.keyDown(more, { key: "ArrowDown" })
    await settle()
    expect(main).not.toHaveBeenCalled()
    expect(screen.queryByRole("menu")).toBeNull()
    rerender(split(false))
    fireEvent.click(action)
    expect(main).toHaveBeenCalledTimes(1)
  })

  it("gives its main half the same space before a leading icon as an ActionButton", () => {
    for (const size of BUTTON_SIZES) {
      render(
        <ActionButton purpose={purpose} size={size} icon={Plus}>
          New agent…
        </ActionButton>,
      )
      const action = screen.getByRole("button", { name: "New agent…" })
      const actionIcon = action.querySelector("svg")?.getAttribute("data-icon")
      cleanup()
      render(
        <SplitButton
          purpose={purpose}
          size={size}
          icon={Plus}
          onClick={() => {}}
          menuLabel="More"
          menu={<DropdownMenuContent />}
        >
          New agent…
        </SplitButton>,
      )
      const main = screen.getByRole("button", { name: "New agent…" })
      const mainIcon = main.querySelector("svg")?.getAttribute("data-icon")
      expect(mainIcon, size).toBe(actionIcon)
      expect(mainIcon, size).toBe("inline-start")
      expect(main.className.split(/\s+/).sort(), size).toEqual(action.className.split(/\s+/).sort())
      cleanup()
    }
  })

  it("keeps both halves in one group, at every size, at the touch floor", () => {
    for (const size of BUTTON_SIZES) {
      render(
        <SplitButton
          purpose={purpose}
          size={size}
          onClick={() => {}}
          menuLabel="More"
          menu={<DropdownMenuContent />}
        >
          Go
        </SplitButton>,
      )
      const main = screen.getByRole("button", { name: "Go" })
      const more = screen.getByRole("button", { name: "More" })
      expect(main.closest('[role="group"]'), size).toBe(more.closest('[role="group"]'))
      for (const half of [main, more]) {
        const tokens = half.className.split(/\s+/)
        if (size === "xl") {
          // 40px everywhere: a finger's size already.
          expect(tokens, size).toContain("h-10")
          const touch = tokens.filter((t) => t.startsWith("max-md:") || t.startsWith("pointer-coarse:"))
          expect(touch, size).toEqual(half === more ? ["max-md:w-10", "pointer-coarse:w-10"] : [])
          continue
        }
        expect(tokens, size).toContain("max-md:min-h-10")
        expect(tokens, size).toContain("pointer-coarse:min-h-10")
        if (half === more) {
          expect(tokens, size).toContain("max-md:w-10")
          expect(tokens, size).toContain("pointer-coarse:w-10")
        }
      }
      cleanup()
    }
  })
})
