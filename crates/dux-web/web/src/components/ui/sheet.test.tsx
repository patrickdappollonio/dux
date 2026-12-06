// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest"
import { cleanup, render } from "@testing-library/react"

import { installBrowserHistory } from "@/test/browserHistory"

// A sheet closes on Back through the store, so the real store is loaded over a
// history that has an entry for it.
installBrowserHistory()
vi.stubGlobal(
  "fetch",
  vi.fn(() => Promise.reject(new Error("offline test"))),
)
await import("@/lib/store")

import { Sheet, SheetContent, SheetTitle } from "./sheet"

afterEach(cleanup)

describe("SheetContent close button touch size", () => {
  // jsdom cannot evaluate media queries, so the classes are what can be pinned.
  it("gives the 28px corner close button a 7px margin per side at phone width and on a coarse pointer, a 40px tap area across its 1px border (a browser must measure 40px), without growing or moving its visible box", () => {
    render(
      <Sheet open>
        <SheetContent side="bottom">
          <SheetTitle>Title</SheetTitle>
        </SheetContent>
      </Sheet>,
    )
    const classes = Array.from(
      document.querySelector('[data-slot="sheet-close"]')?.classList ?? [],
    )
    expect(
      classes,
      "the 28px close button needs an invisible margin at phone width and under a coarse pointer, and none otherwise",
    ).toEqual(
      expect.arrayContaining([
        "after:hidden",
        "max-md:after:block",
        "pointer-coarse:after:block",
        "after:-inset-[7px]",
      ]),
    )
    expect(
      classes.filter((c) => /size-1[01]/.test(c)),
      "growing the box moves the X glyph with it, so the box stays 28px",
    ).toEqual([])
    expect(classes).toContain("size-7")
    const corner = Array.from(document.querySelector('[data-slot="sheet-close"]')?.parentElement?.classList ?? [])
    expect(corner, "the dialog's corner X sits 8px from the corner, and so does the sheet's").toEqual(
      expect.arrayContaining(["absolute", "top-2", "right-2"]),
    )
  })
})

describe("SheetContent full height", () => {
  // jsdom lays nothing out, so the height the classes resolve to is what can be
  // pinned; a browser must measure the sheet at the viewport height less 40px.
  it("keeps a full-height bottom sheet from also asking for its content height", () => {
    render(
      <Sheet open>
        <SheetContent side="bottom" fullHeight>
          <SheetTitle>Title</SheetTitle>
        </SheetContent>
      </Sheet>,
    )
    const classes = Array.from(document.querySelector('[data-slot="sheet-content"]')?.classList ?? [])
    expect(classes).toContain("data-[side=bottom]:h-[calc(100dvh-2.5rem)]")
    expect(classes).not.toContain("data-[side=bottom]:h-auto")
  })
})
