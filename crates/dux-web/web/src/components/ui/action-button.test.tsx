// @vitest-environment jsdom
import { readFileSync } from "node:fs"
import { resolve } from "node:path"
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
import { Dialog, DialogContent, DialogTitle } from "@/components/ui/dialog"
import { DropdownMenu, DropdownMenuTrigger } from "@/components/ui/dropdown-menu"
import { takesSpaceInText } from "@/components/ui/linkTextSpaceGuard"

afterEach(() => cleanup())

// Class tokens with no variant prefix: what the button looks like at rest,
// before a hover, a focus, a press or a layout changes it.
const atRest = (el: Element) => (el.getAttribute("class") ?? "").split(/\s+/).filter((t) => t !== "" && !t.includes(":"))
const tokens = (el: Element) => el.className.split(/\s+/).filter(Boolean)

describe("ActionButton", () => {
  it("is named by its words alone and describes itself by the line under them", () => {
    render(
      <ActionButton purpose="standard" width="rowWrap" description="Starts a session in a new folder.">
        New agent
      </ActionButton>,
    )
    const button = screen.getByRole("button", { name: "New agent" })
    expect(document.getElementById(button.getAttribute("aria-describedby") ?? "")?.textContent).toBe(
      "Starts a session in a new folder.",
    )
  })

  // The hand comes from the family's own classes, which the app-wide rule for
  // other pressable things must not override: an unlayered rule outranks every
  // utility, so it leaves the family's buttons out.
  it.each(BUTTON_PURPOSES)("owns its cursor as a %s button: a hand when it can be pressed, never when it cannot", (purpose) => {
    const draw = (state: "ready" | "disabled" | "loading") =>
      purpose === "link" ? (
        <ActionButton purpose="link" linkIn="standalone" href="https://example.com/docs" disabled={state === "disabled"} loading={state === "loading"}>
          {state}
        </ActionButton>
      ) : purpose === "quiet" ? (
        <ActionButton purpose="quiet" quietIn="toolbar" disabled={state === "disabled"} loading={state === "loading"}>
          {state}
        </ActionButton>
      ) : (
        <ActionButton purpose={purpose} disabled={state === "disabled"} loading={state === "loading"}>
          {state}
        </ActionButton>
      )
    render(
      <>
        {draw("ready")}
        {draw("disabled")}
        {draw("loading")}
      </>,
    )
    const role = purpose === "link" ? "link" : "button"
    const cursors = (name: string) => tokens(screen.getByRole(role, { name })).filter((t) => t.includes("cursor-"))
    expect(cursors("ready")).toContain("cursor-pointer")
    for (const name of ["disabled", "loading"]) {
      const button = screen.getByRole(role, { name })
      const off = cursors(name).filter((t) => !t.endsWith("cursor-pointer"))
      expect(off.some((t) => t === "cursor-not-allowed" || (button.matches("[aria-disabled]") && t === "aria-disabled:cursor-not-allowed") || (button.matches(":disabled") && t === "disabled:cursor-not-allowed")), `${purpose} ${name}: ${off.join(" ")}`).toBe(true)
      expect(off.filter((t) => t.endsWith("!")), name).toEqual([])
    }
    const css = readFileSync(resolve(__dirname, "../../index.css"), "utf8")
    const appWide = css.split("\n").find((line) => /\{\s*cursor:\s*pointer;\s*\}/.test(line)) ?? ""
    const left = /:not\((.*)\)\s*\{/.exec(appWide)?.[1] ?? ":not(*)"
    for (const name of ["ready", "disabled", "loading"]) {
      expect(screen.getByRole(role, { name }).matches(left), `${purpose} ${name} is left out of ${appWide}`).toBe(true)
    }
  })

  // A menu trigger or a dialog's close renders the family's button with its own
  // name for it, so what the app-wide rule leaves out must survive the rename.
  it("stays out of the app-wide cursor rule when a menu trigger or a dialog's close renders it", () => {
    const css = readFileSync(resolve(__dirname, "../../index.css"), "utf8")
    const appWide = css.split("\n").find((line) => /\{\s*cursor:\s*pointer;\s*\}/.test(line)) ?? ""
    const left = /:not\((.*)\)\s*\{/.exec(appWide)?.[1]
    expect(left, appWide).toBeDefined()
    render(
      <>
        <DropdownMenu>
          <DropdownMenuTrigger render={<ActionButton purpose="standard" opensMenu>Sort</ActionButton>} />
        </DropdownMenu>
        <Dialog open>
          <DialogContent>
            <DialogTitle>Title</DialogTitle>
          </DialogContent>
        </Dialog>
      </>,
    )
    // The open dialog hides the rest of the page from a screen reader.
    const trigger = document.querySelector('[data-slot="dropdown-menu-trigger"]')!
    const close = document.querySelector('[data-slot="dialog-close"]')!
    expect(trigger.textContent).toBe("Sort")
    expect(trigger.matches(left!), "the menu trigger").toBe(true)
    expect(close.matches(left!), "the dialog's close").toBe(true)
  })

  it.each(BUTTON_PURPOSES)("names a %s button by its words and runs its action", (purpose) => {
    const press = vi.fn()
    render(
      purpose === "link" ? (
        <ActionButton purpose="link" linkIn="standalone" href="https://example.com/docs" icon={Trash2} onClick={press}>
          Remove the folder
        </ActionButton>
      ) : (
        <ActionButton purpose={purpose} icon={Trash2} onClick={press}>
          Remove the folder
        </ActionButton>
      ),
    )
    const button = screen.getByRole(purpose === "link" ? "link" : "button", { name: "Remove the folder" })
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

  it("is a real link, drawn as an anchor with its address", () => {
    render(
      <ActionButton purpose="link" linkIn="text" href="https://example.com/docs">
        Open the docs
      </ActionButton>,
    )
    const link = screen.getByRole("link", { name: "Open the docs" })
    expect(link.tagName).toBe("A")
    expect(link.getAttribute("href")).toBe("https://example.com/docs")
  })

  it("runs a standalone link's key and auxiliary-click handlers", () => {
    const key = vi.fn()
    const aux = vi.fn()
    render(
      <ActionButton purpose="link" linkIn="standalone" href="https://example.com/docs" onKeyDown={key} onAuxClick={aux}>
        Do something
      </ActionButton>,
    )
    const button = screen.getByRole("link", { name: "Do something" })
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
    expect(tokens(link)).toContain("cursor-not-allowed")
    fireEvent.click(link)
    expect(press).not.toHaveBeenCalled()
    const middle = new MouseEvent("auxclick", { bubbles: true, cancelable: true, button: 1 })
    expect(link.dispatchEvent(middle)).toBe(false)
    expect(middle.defaultPrevented).toBe(true)
    const enter = new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true })
    expect(link.dispatchEvent(enter)).toBe(false)
  })

  it("hands a button that goes to an address everything its caller passes", () => {
    const ref = { current: null as HTMLAnchorElement | null }
    const click = vi.fn()
    const aux = vi.fn()
    const key = vi.fn()
    render(
      <ActionButton
        purpose="primary"
        href="https://example.com/notes"
        ref={ref}
        id="notes"
        data-testid="notes-door"
        aria-describedby="why"
        onClick={(event) => {
          event.preventDefault()
          click()
        }}
        onAuxClick={aux}
        onKeyDown={key}
      >
        Open the notes
      </ActionButton>,
    )
    const link = screen.getByRole("link", { name: "Open the notes" })
    expect(ref.current).toBe(link)
    expect(link.id).toBe("notes")
    expect(link.getAttribute("data-testid")).toBe("notes-door")
    expect(link.getAttribute("aria-describedby")).toBe("why")
    fireEvent.click(link)
    link.dispatchEvent(new MouseEvent("auxclick", { bubbles: true, cancelable: true, button: 1 }))
    fireEvent.keyDown(link, { key: "Enter" })
    expect([click, aux, key].map((handler) => handler.mock.calls.length)).toEqual([1, 1, 1])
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
    expect(link).toContain("max-md:min-h-10")
    expect(link).toContain("pointer-coarse:min-h-10")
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
    const next = document.body.innerHTML.replace(/ (?:max-md:min-h-10|pointer-coarse:min-h-10)/g, "")
    expect(next).toBe(old)
  })

  it("underlines a link at rest, and nothing else", () => {
    for (const purpose of BUTTON_PURPOSES) {
      render(
        purpose === "link" ? (
          <ActionButton purpose="link" linkIn="standalone" href="https://example.com/docs">Go</ActionButton>
        ) : (
          <ActionButton purpose={purpose}>Go</ActionButton>
        ),
      )
      const underlined = atRest(screen.getByRole(purpose === "link" ? "link" : "button", { name: "Go" })).includes("underline")
      expect(underlined, purpose).toBe(purpose === "link")
      cleanup()
    }
  })

  // On a phone and under a finger every button, icon-only ones in both
  // directions, is at least 40px whatever size a screen asks for.
  it("keeps every purpose and size at the touch floor on a phone and under a finger", () => {
    for (const purpose of BUTTON_PURPOSES) {
      for (const size of BUTTON_SIZES) {
        render(
          purpose === "link" ? (
            <ActionButton purpose="link" linkIn="standalone" href="https://example.com/docs" size={size}>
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
        const classes = (name: string) => tokens(screen.getByRole(purpose === "link" && name === "Words" ? "link" : "button", { name }))
        if (size === "xl") {
          // 40px everywhere: a finger's size already, so it never grows.
          expect(classes("Words"), `${purpose} ${size}`).toContain("h-10")
          if (purpose !== "link") expect(classes("Icon"), `${purpose} ${size}`).toContain("size-10")
          for (const name of purpose === "link" ? ["Words"] : ["Words", "Icon"]) {
            expect(classes(name).filter((t) => /^(?:max-md|pointer-coarse):/.test(t)), `${purpose} ${size}`).toEqual([])
          }
          cleanup()
          continue
        }
        for (const floor of ["max-md:min-h-10", "pointer-coarse:min-h-10"]) {
          expect(classes("Words"), `${purpose} ${size}`).toContain(floor)
        }
        if (purpose !== "link") {
          for (const floor of ["max-md:min-w-10", "pointer-coarse:min-w-10"]) {
            expect(classes("Icon"), `${purpose} ${size}`).toContain(floor)
          }
        }
        cleanup()
      }
    }
  })

  describe("loading", () => {
    // Every purpose but the in-text link, drawn by `draw`, with words or icon-only.
    type Kind = { purpose: ButtonPurpose; iconOnly: boolean; href?: string }
    const KINDS: Kind[] = [
      ...(["primary", "standard", "quiet", "danger"] as const).flatMap((purpose) => [
        { purpose, iconOnly: false },
        { purpose, iconOnly: true },
      ]),
      { purpose: "link", iconOnly: false, href: "https://example.com/docs" },
    ]
    const label = (k: Kind, size: string) => `${k.purpose}${k.iconOnly ? " icon" : ""}${k.href ? " address" : ""} ${size}`
    function draw(k: Kind, size: (typeof BUTTON_SIZES)[number], loading: boolean | undefined, withIcon: boolean, onClick = () => {}) {
      const icon = withIcon || k.iconOnly ? Trash2 : undefined
      if (k.purpose === "link") {
        return (
          <ActionButton purpose="link" linkIn="standalone" href={k.href ?? "https://example.com/docs"} size={size} icon={icon} loading={loading} onClick={onClick}>
            Save
          </ActionButton>
        )
      }
      if (k.iconOnly) {
        return (
          <ActionButton purpose={k.purpose} size={size} icon={Trash2} iconOnly loading={loading} onClick={onClick}>
            Save
          </ActionButton>
        )
      }
      if (k.purpose === "quiet") {
        return (
          <ActionButton purpose="quiet" quietIn="toolbar" size={size} icon={icon} loading={loading} onClick={onClick}>
            Save
          </ActionButton>
        )
      }
      return (
        <ActionButton purpose={k.purpose} size={size} icon={icon} loading={loading} onClick={onClick}>
          Save
        </ActionButton>
      )
    }
    const control = (k: Kind) => screen.getByRole(k.href ? "link" : "button", { name: "Save" })
    const spinners = (el: Element) => el.querySelectorAll('[class*="animate-spin"]')

    it("shows a spinner in the icon's place, takes no press and says it is busy, for every purpose and size", () => {
      for (const k of KINDS) {
        for (const size of BUTTON_SIZES) {
          for (const withIcon of [false, true]) {
            const press = vi.fn()
            render(draw(k, size, true, withIcon, press))
            const el = control(k)
            const name = `${label(k, size)} ${withIcon ? "icon" : "no icon"}`
            expect(spinners(el), name).toHaveLength(1)
            expect(el.querySelectorAll("svg"), `${name}: the spinner is the only glyph`).toHaveLength(1)
            expect(el.getAttribute("aria-busy"), name).toBe("true")
            expect(el.getAttribute("href"), name).toBeNull()
            fireEvent.click(el)
            fireEvent.keyDown(el, { key: "Enter" })
            expect(press, name).not.toHaveBeenCalled()
            if (!k.iconOnly) {
              const first = el.firstElementChild
              expect(first?.contains(spinners(el)[0]), `${name}: the spinner comes before the words`).toBe(true)
            }
            cleanup()
          }
        }
      }
    })

    it("keeps the focus it had when loading began, and gives the press back when it ends", () => {
      for (const k of KINDS) {
        const press = vi.fn()
        const { rerender } = render(draw(k, "md", false, false, press))
        control(k).focus()
        rerender(draw(k, "md", true, false, press))
        expect(control(k).getAttribute("aria-busy"), label(k, "md")).toBe("true")
        expect(document.activeElement, label(k, "md")).toBe(control(k))
        expect(control(k).hasAttribute("disabled"), label(k, "md")).toBe(false)
        rerender(draw(k, "md", false, false, press))
        expect(control(k).getAttribute("aria-busy"), label(k, "md")).toBeNull()
        expect(spinners(control(k)), label(k, "md")).toHaveLength(0)
        if (k.href) control(k).addEventListener("click", (event) => event.preventDefault())
        fireEvent.click(control(k))
        expect(press, label(k, "md")).toHaveBeenCalledTimes(1)
        cleanup()
      }
    })

    // jsdom lays nothing out, so the width is summed from the tokens that set
    // it: both side paddings, and the spinner with its gap while it shows.
    const PX = (token: string) => {
      const arbitrary = /^\[(\d+(?:\.\d+)?)px\]$/.exec(token)
      return arbitrary ? Number(arbitrary[1]) : Number(token) * 4
    }
    function width(el: Element): number {
      const found = atRest(el)
      const last = (re: RegExp) => found.filter((t) => re.test(t)).map((t) => t.replace(re, "$1")).at(-1)
      const pad = last(/^px-(.+)$/)
      expect(pad, el.outerHTML).toBeDefined()
      let total = 2 * PX(pad!)
      const spinner = spinners(el)[0]
      if (spinner !== undefined) {
        const gap = last(/^gap-(.+)$/)
        const size = atRest(spinner).find((t) => t.startsWith("size-"))
        expect(gap, el.outerHTML).toBeDefined()
        total += PX(gap!) + PX(size!.slice("size-".length))
      }
      return total
    }

    it("looks at rest like a button that cannot load, and grows by the spinner while it loads", () => {
      for (const k of KINDS.filter((kind) => !kind.iconOnly)) {
        for (const size of BUTTON_SIZES) {
          render(draw(k, size, undefined, false))
          const cannotLoad = control(k).className
          cleanup()
          render(draw(k, size, false, false))
          expect(control(k).className, label(k, size)).toBe(cannotLoad)
          const atRestWidth = width(control(k))
          cleanup()
          render(draw(k, size, true, false))
          const spinner = spinners(control(k))[0]
          const grows = width(control(k)) - atRestWidth
          const gap = atRest(control(k)).filter((t) => t.startsWith("gap-")).at(-1)!.slice("gap-".length)
          const spinnerSize = atRest(spinner).find((t) => t.startsWith("size-"))!.slice("size-".length)
          expect(grows, label(k, size)).toBe(PX(gap) + PX(spinnerSize))
          cleanup()
        }
      }
    })

    it("keeps a button with an icon at its padding, the spinner taking the icon's size, icon-only too", () => {
      for (const k of KINDS) {
        for (const size of BUTTON_SIZES) {
          render(draw(k, size, false, true))
          const icon = control(k).querySelector("svg")!
          const before = control(k).className
          cleanup()
          render(draw(k, size, true, true))
          expect(control(k).className.replace(/ ?aria-disabled:\S+/g, ""), label(k, size)).toBe(before)
          const spinner = spinners(control(k))[0]
          const iconSize = atRest(icon).find((t) => t.startsWith("size-"))
          const iconFromButton = /\[&_svg:not\(\[class\*='size-'\]\)\]:(size-[\d.]+)/
          const expected = iconSize ?? tokens(control(k)).map((t) => iconFromButton.exec(t)?.[1]).filter(Boolean).at(-1)
          expect(atRest(spinner).find((t) => t.startsWith("size-")), label(k, size)).toBe(expected)
          cleanup()
        }
      }
    })
  })

  // The overhang is measured from the padding box, inside the 1px border.
  it("reaches a 40px press area by overhang at every size below 40px, keeping its drawn height", () => {
    for (const size of BUTTON_SIZES.filter((s) => s !== "xl")) {
      render(
        <ActionButton purpose="standard" size={size} touch="overhang">
          Go
        </ActionButton>,
      )
      const found = tokens(screen.getByRole("button", { name: "Go" }))
      expect(found.filter((t) => t.includes("min-h-")), size).toEqual([])
      const height = Number(found.find((t) => /^h-\d+$/.test(t))!.slice(2)) * 4
      const inset = found.map((t) => /^after:-inset-y-\[(\d+)px\]$/.exec(t)?.[1]).find(Boolean)
      expect(height - 2 + 2 * Number(inset), size).toBe(40)
      expect(found, size).toEqual(
        expect.arrayContaining(["relative", "after:absolute", "after:hidden", "max-md:after:block", "pointer-coarse:after:block"]),
      )
      cleanup()
    }
  })

  it("ends a button that opens a menu in a chevron after its words, spaced as an icon at that end", () => {
    render(
      <>
        <ActionButton purpose="standard" icon={FolderOpen} opensMenu>
          Sort
        </ActionButton>
        <ActionButton purpose="quiet" quietIn="controlStrip" opensMenu>
          UTF-8
        </ActionButton>
        <ActionButton purpose="standard">Plain</ActionButton>
      </>,
    )
    for (const name of ["Sort", "UTF-8"]) {
      const button = screen.getByRole("button", { name })
      const last = button.lastElementChild!
      expect(last.tagName.toLowerCase(), name).toBe("svg")
      expect(last.getAttribute("data-icon"), name).toBe("inline-end")
      expect(button.textContent, name).toBe(name)
    }
    expect(screen.getByRole("button", { name: "Plain" }).querySelector("svg")).toBeNull()
  })

  it("puts a spinner in the chevron's place while its menu's action works, still pressable", () => {
    const press = vi.fn()
    render(
      <ActionButton purpose="standard" opensMenu="working" onClick={press}>
        3 selected
      </ActionButton>,
    )
    const button = screen.getByRole("button", { name: "3 selected" }) as HTMLButtonElement
    expect(button.getAttribute("aria-busy")).toBe("true")
    expect(button.disabled).toBe(false)
    expect(button.lastElementChild?.getAttribute("data-icon")).toBe("inline-end")
    expect(button.lastElementChild?.querySelector('[class*="animate-spin"]')).not.toBeNull()
    expect(button.querySelector(".lucide-chevron-down")).toBeNull()
    fireEvent.click(button)
    expect(press).toHaveBeenCalledTimes(1)
  })

  it("says whether a toggle is on and fills it while it is, and leaves a plain button no pressed state", () => {
    render(
      <>
        <ActionButton purpose="standard" pressed>
          On
        </ActionButton>
        <ActionButton purpose="standard" pressed={false}>
          Off
        </ActionButton>
        <ActionButton purpose="standard">Plain</ActionButton>
      </>,
    )
    const on = screen.getByRole("button", { name: "On" })
    const off = screen.getByRole("button", { name: "Off" })
    const plain = screen.getByRole("button", { name: "Plain" })
    expect(on.getAttribute("aria-pressed")).toBe("true")
    expect(off.getAttribute("aria-pressed")).toBe("false")
    expect(plain.hasAttribute("aria-pressed")).toBe(false)
    // The fill is keyed to aria-pressed, so a toggle that is off keeps the
    // outlined look of its purpose.
    expect(tokens(on)).toContain("aria-pressed:bg-primary")
    expect(tokens(off)).toContain("aria-pressed:bg-primary")
    expect(tokens(plain)).not.toContain("aria-pressed:bg-primary")
  })

  it("folds its words away on a phone, leaving its icon square and its words its name", () => {
    render(
      <ActionButton purpose="standard" size="sm" icon={FolderOpen} foldWords="phone">
        Fit width
      </ActionButton>,
    )
    const button = screen.getByRole("button", { name: "Fit width" })
    expect(screen.getByText("Fit width").className).toContain("max-md:sr-only")
    expect(tokens(button)).toEqual(expect.arrayContaining(["max-md:min-w-10", "max-md:px-0"]))
  })

  it("stretches across its cell at its own height and touch floor, its words centred", () => {
    render(
      <>
        <ActionButton purpose="primary" width="stretch">
          Wide
        </ActionButton>
        <ActionButton purpose="primary">Narrow</ActionButton>
      </>,
    )
    const wide = tokens(screen.getByRole("button", { name: "Wide" }))
    const narrow = tokens(screen.getByRole("button", { name: "Narrow" }))
    expect(wide).toContain("w-full")
    expect(wide.filter((t) => t !== "w-full").sort()).toEqual([...narrow].sort())
  })

  it("reaches a 40px press area around an icon-only square, keeping the square's size", () => {
    for (const size of BUTTON_SIZES.filter((s) => s !== "xl")) {
      render(
        <ActionButton purpose="quiet" size={size} icon={X} iconOnly touch="around">
          Close
        </ActionButton>,
      )
      const found = tokens(screen.getByRole("button", { name: "Close" }))
      expect(found.filter((t) => /min-[hw]-/.test(t)), size).toEqual([])
      const side = Number(found.find((t) => /^size-\d+$/.test(t))!.slice(5)) * 4
      const inset = found.map((t) => /^after:-inset-\[(\d+)px\]$/.exec(t)?.[1]).find(Boolean)
      expect(side - 2 + 2 * Number(inset), size).toBe(40)
      expect(found, size).toEqual(
        expect.arrayContaining(["relative", "after:absolute", "after:hidden", "max-md:after:block", "pointer-coarse:after:block"]),
      )
      cleanup()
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
