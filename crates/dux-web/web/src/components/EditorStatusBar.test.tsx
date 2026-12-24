// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest"
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react"

const copyMock = vi.fn(async (_text: string) => true)
vi.mock("@/lib/clipboard", () => ({
  copyToClipboard: (text: string) => copyMock(text),
}))
const successMock = vi.fn()
const errorMock = vi.fn()
vi.mock("@/lib/notify", () => ({
  notifySuccess: (...a: unknown[]) => successMock(...a),
  notifyError: (...a: unknown[]) => errorMock(...a),
}))

import { EditorStatusBar, type StatusBarEditor } from "./EditorStatusBar"
import { FileDiskBanner } from "./FileDiskBanner"
import type { StatusBarPlan } from "@/lib/editorStatus"

if (!Element.prototype.getAnimations) {
  Element.prototype.getAnimations = () => []
}

function fakeEditor() {
  const listeners = new Set<() => void>()
  const subscribe = (cb: () => void) => {
    listeners.add(cb)
    return { dispose: () => listeners.delete(cb) }
  }
  const state = {
    line: 1,
    column: 1,
    selected: 0,
    lines: 3,
    eol: "\n",
    insertSpaces: true,
    tabSize: 2,
  }
  const editor: StatusBarEditor = {
    getModel: () => ({
      getLineCount: () => state.lines,
      getEOL: () => state.eol,
      getOptions: () => ({
        insertSpaces: state.insertSpaces,
        tabSize: state.tabSize,
        indentSize: state.tabSize,
      }),
      getValueLengthInRange: () => state.selected,
    }),
    getPosition: () => ({ lineNumber: state.line, column: state.column }),
    getSelection: () => ({ isEmpty: () => state.selected === 0 }),
    onDidChangeCursorSelection: subscribe,
    onDidChangeModelContent: subscribe,
    onDidChangeModel: subscribe,
    onDidChangeModelOptions: subscribe,
  }
  return {
    editor,
    state,
    fire: () => act(() => listeners.forEach((cb) => cb())),
    listenerCount: () => listeners.size,
  }
}

const FULL: StatusBarPlan = {
  path: "src/main.rs",
  dirty: false,
  readOnly: false,
  size: 1536,
  dimensions: null,
  duration: null,
  editing: true,
  language: true,
  encoding: null,
  mixedEol: false,
  readOnlyReason: null,
}

function renderBar(plan: StatusBarPlan, editor: StatusBarEditor | null) {
  return render(
    <EditorStatusBar
      plan={plan}
      editor={editor}
      languageLabel="Rust"
      languagePicker={{ choices: [], current: undefined, onPick: () => {} }}
    />,
  )
}

describe("the editor status bar", () => {
  afterEach(cleanup)

  it("does not reopen the language picker by itself once it has been taken away, and puts focus somewhere real", async () => {
    const { openModals } = await import("@/lib/modalHistory")
    const fallback = document.createElement("div")
    fallback.tabIndex = -1
    document.body.appendChild(fallback)
    const bar = (language: boolean) => (
      <EditorStatusBar
        plan={{ ...FULL, language }}
        editor={null}
        languageLabel="Rust"
        languagePicker={{
          choices: [],
          current: undefined,
          onPick: () => {},
          fallbackFocus: () => fallback,
        }}
      />
    )
    const view = render(bar(true))
    fireEvent.click(screen.getByRole("button", { name: "Syntax language: Rust" }))
    await screen.findByRole("combobox", { name: "Search languages" })
    view.rerender(bar(false))
    await waitFor(() => expect(openModals()).toEqual([]))
    expect(document.activeElement).toBe(fallback)
    view.rerender(bar(true))
    expect(screen.queryByRole("combobox", { name: "Search languages" })).toBeNull()
    fallback.remove()
  })

  it("names the language popup, and focuses its search on every pointer", async () => {
    const { stubMatchMedia } = await import("@/test/matchMedia")
    for (const coarse of [false, true]) {
      const media = stubMatchMedia({ "(pointer: coarse)": coarse })
      const view = renderBar(FULL, null)
      fireEvent.click(screen.getByRole("button", { name: "Syntax language: Rust" }))
      expect(await screen.findByRole("dialog", { name: "Syntax language" })).toBeTruthy()
      await waitFor(() =>
        expect(document.activeElement).toBe(
          screen.getByRole("combobox", { name: "Search languages" }),
        ),
      )
      view.unmount()
      media.restore()
    }
  })


  it("shows the path, the live cursor, the line count, indentation, line endings, size and language", () => {
    const fake = fakeEditor()
    renderBar(FULL, fake.editor)
    expect(screen.getByText("src/main.rs")).toBeTruthy()
    expect(screen.getByText("Ln 1, Col 1")).toBeTruthy()
    expect(screen.getByText("3 lines")).toBeTruthy()
    expect(screen.getByText("Spaces: 2")).toBeTruthy()
    expect(screen.getByText("LF")).toBeTruthy()
    expect(screen.getByText("1.5 KiB")).toBeTruthy()
    expect(
      screen.getByRole("button", { name: "Syntax language: Rust" }),
    ).toBeTruthy()
    expect(screen.queryByText(/utf-?8/i)).toBeNull()
  })

  it("follows the cursor, the content and the model options as they change", () => {
    const fake = fakeEditor()
    renderBar(FULL, fake.editor)
    fake.state.line = 7
    fake.state.column = 12
    fake.state.selected = 5
    fake.state.lines = 40
    fake.state.eol = "\r\n"
    fake.state.insertSpaces = false
    fake.state.tabSize = 4
    fake.fire()
    expect(screen.getByText("Ln 7, Col 12 (5 selected)")).toBeTruthy()
    expect(screen.getByText("40 lines")).toBeTruthy()
    expect(screen.getByText("Tabs: 4")).toBeTruthy()
    expect(screen.getByText("CRLF")).toBeTruthy()
  })

  it("never paints the previous editor's numbers when a new one arrives", () => {
    const first = fakeEditor()
    first.state.line = 9
    first.state.column = 3
    const { rerender } = renderBar(FULL, first.editor)
    expect(screen.getByText("Ln 9, Col 3")).toBeTruthy()
    const bar = (editor: StatusBarEditor | null) => (
      <EditorStatusBar
        plan={FULL}
        editor={editor}
        languageLabel="Rust"
        languagePicker={{ choices: [], current: undefined, onPick: () => {} }}
      />
    )
    rerender(bar(null))
    // Every text the bar paints on the way to the new editor, recorded as it
    // changes: the old file's position must not be one of them.
    const seen: string[] = []
    const observer = new MutationObserver((records) => {
      for (const r of records) {
        if (r.oldValue !== null) seen.push(r.oldValue)
      }
    })
    observer.observe(document.body, {
      subtree: true,
      characterData: true,
      characterDataOldValue: true,
      childList: true,
    })
    const second = fakeEditor()
    second.state.line = 2
    second.state.column = 8
    rerender(bar(second.editor))
    seen.push(...observer.takeRecords().flatMap((r) => (r.oldValue === null ? [] : [r.oldValue])))
    observer.disconnect()
    expect(screen.getByText("Ln 2, Col 8")).toBeTruthy()
    expect(seen).not.toContain("Ln 9, Col 3")
  })

  it("lets go of the editor's events when it unmounts", () => {
    const fake = fakeEditor()
    const { unmount } = renderBar(FULL, fake.editor)
    expect(fake.listenerCount()).toBeGreaterThan(0)
    unmount()
    expect(fake.listenerCount()).toBe(0)
  })

  it("keeps the dirty dot's tooltip text for a screen reader, and says read-only", () => {
    renderBar({ ...FULL, dirty: true, readOnly: true }, fakeEditor().editor)
    expect(screen.getByText("unsaved changes").className).toContain("sr-only")
    expect(screen.getByText("read-only")).toBeTruthy()
  })

  it("carries nothing with no file open, at the same height", () => {
    const { container } = renderBar(
      {
        path: null,
        dirty: false,
        readOnly: false,
        size: null,
        dimensions: null,
        duration: null,
        editing: false,
        language: false,
        encoding: null,
        mixedEol: false,
        readOnlyReason: null,
      },
      null,
    )
    const bar = container.firstElementChild as HTMLElement
    expect(bar.textContent).toBe("")
    expect(bar.className).toContain("h-6.5")
  })

  it("carries only the path and the dimensions for an image", () => {
    const { container } = renderBar(
      {
        ...FULL,
        path: "logo.png",
        size: null,
        dimensions: { width: 640, height: 480 },
        editing: false,
        language: false,
      },
      null,
    )
    expect(screen.getByText("640 × 480")).toBeTruthy()
    expect(container.textContent).toBe("logo.png640 × 480")
  })

  it("carries the path, the length and the picture size for a video", () => {
    const { container } = renderBar(
      {
        ...FULL,
        path: "demo/clip.mp4",
        size: null,
        dimensions: { width: 1280, height: 720 },
        duration: 95.5,
        editing: false,
        language: false,
      },
      null,
    )
    expect(container.textContent).toBe("demo/clip.mp41:351280 × 720")
  })

  it("leaves out the editor's items when Monaco is not what is on screen", () => {
    const fake = fakeEditor()
    renderBar({ ...FULL, editing: false, language: false }, fake.editor)
    expect(screen.queryByText(/^Ln /)).toBeNull()
    expect(screen.queryByText(/lines$/)).toBeNull()
    expect(screen.queryByRole("button", { name: /syntax language/i })).toBeNull()
    expect(screen.getByText("1.5 KiB")).toBeTruthy()
  })

  it("copies the path when it is pressed, and says so", async () => {
    renderBar(FULL, null)
    const button = screen.getByRole("button", { name: "Copy path src/main.rs" })
    // The path keeps its file name in view: it ellipsizes at the start.
    expect(button.querySelector("bdi")?.textContent).toBe("src/main.rs")
    // A control on a touch screen, so it carries the 40px floor.
    expect(button.className).toContain("pointer-coarse:min-w-10")
    expect(button.className).toContain("pointer-coarse:h-10")
    expect(button.className).toContain("h-full")
    fireEvent.click(button)
    await waitFor(() => expect(successMock).toHaveBeenCalled())
    expect(copyMock).toHaveBeenCalledWith("src/main.rs")
    expect(successMock.mock.calls[0][0]).toContainEqual({
      name: "src/main.rs",
      quoted: false,
    })
  })

  it("says so when the browser refuses the copy", async () => {
    copyMock.mockResolvedValueOnce(false)
    renderBar(FULL, null)
    fireEvent.click(screen.getByRole("button", { name: "Copy path src/main.rs" }))
    await waitFor(() => expect(errorMock).toHaveBeenCalled())
  })

  it("says Mixed for mixed line endings", () => {
    renderBar({ ...FULL, mixedEol: true }, fakeEditor().editor)
    expect(screen.getByText("Mixed")).toBeTruthy()
    expect(screen.queryByText("LF")).toBeNull()
  })

  it("shows the encoding as a menu on every screen, phones included", async () => {
    render(
      <EditorStatusBar
        plan={{ ...FULL, encoding: "Windows-1252" }}
        editor={fakeEditor().editor}
        languageLabel="Rust"
        languagePicker={{ choices: [], current: undefined, onPick: () => {} }}
        encodingItems={<div role="menuitem">Reopen with encoding</div>}
      />,
    )
    const trigger = screen.getByRole("button", {
      name: "File encoding: Windows-1252",
    })
    expect(trigger.textContent).toContain("Windows-1252")
    expect(trigger.closest(".max-md\\:hidden")).toBeNull()
    // The bar's one control on a touch screen: it and the bar grow to the
    // family's touch floor under a coarse pointer, at any width.
    expect(trigger.className).toContain("pointer-coarse:min-h-10")
    fireEvent.click(trigger)
    expect(await screen.findByText("Reopen with encoding")).toBeTruthy()
  })

  it("keeps only the path, the dirty dot, read-only and the encoding on a phone", () => {
    const fake = fakeEditor()
    const { container } = renderBar(
      { ...FULL, dirty: true, readOnly: true, encoding: "UTF-8" },
      fake.editor,
    )
    const phoneHidden = (text: string | RegExp) =>
      screen.getByText(text).closest(".max-md\\:hidden") !== null
    expect(phoneHidden("src/main.rs")).toBe(false)
    expect(phoneHidden("●")).toBe(false)
    expect(phoneHidden("Ln 1, Col 1")).toBe(true)
    expect(
      screen
        .getByRole("button", { name: "File encoding: UTF-8" })
        .closest(".max-md\\:hidden"),
    ).toBeNull()
    const bar = container.firstElementChild as HTMLElement
    // A finger-tall control and the bar's top border, at phone width and
    // under a finger.
    expect(bar.className).toMatch(/(^| )max-md:h-10\.25( |$)/)
    expect(bar.className).toMatch(/(^| )pointer-coarse:h-10\.25( |$)/)
    // A phone can type into a read-only file too, so it must be told why
    // Save stays disabled.
    expect(phoneHidden("read-only")).toBe(false)
    expect(phoneHidden("3 lines")).toBe(true)
    expect(phoneHidden("Spaces: 2")).toBe(true)
    expect(phoneHidden("LF")).toBe(true)
    expect(phoneHidden("1.5 KiB")).toBe(true)
    expect(
      screen
        .getByRole("button", { name: /syntax language/i })
        .closest(".max-md\\:hidden"),
    ).not.toBeNull()
  })
})

// jsdom draws no layout, so the classes are what can be pinned: `border-border`
// is the outlined look (a quiet button has a transparent border, so a border
// width cannot tell them apart), and `h-8` is the dialog buttons' 32px.
const classesOf = (el: Element) => Array.from(el.classList)
const OUTLINED_AT_DIALOG_HEIGHT = ["border-border", "h-8"]

describe("the editor's controls by where it opens", () => {
  afterEach(cleanup)

  function bar(inDialog: boolean) {
    render(
      <EditorStatusBar
        plan={{ ...FULL, encoding: "UTF-8" }}
        editor={null}
        inDialog={inDialog}
        languageLabel="Rust"
        languagePicker={{ choices: [], current: undefined, onPick: () => {} }}
        localEditor={{ items: null, opening: false }}
      />,
    )
    return [
      screen.getByRole("button", { name: /^Copy path / }),
      screen.getByRole("button", { name: /^File encoding: / }),
      screen.getByRole("button", { name: /^Syntax language: / }),
      screen.getByRole("button", { name: "Open local editor" }),
    ]
  }

  // As a code editor's status bar: words at rest, a button on hover and focus.
  it("draws the status bar's controls without an outline at the dialog buttons' height in the dialog", () => {
    for (const button of bar(true)) {
      const classes = classesOf(button)
      const name = button.getAttribute("aria-label") ?? button.textContent ?? ""
      expect(classes, name).not.toContain("border-border")
      expect(classes, name).toEqual(expect.arrayContaining(["h-8", "hover:bg-muted"]))
    }
  })

  it("keeps the dialog's Copy path words cut at the start and in the monospace face", () => {
    const [copy] = bar(true)
    expect(classesOf(copy)).toEqual(expect.arrayContaining(["min-w-0", "shrink", "justify-start"]))
    const words = copy.querySelector("[data-truncate=start]")
    expect(words).not.toBeNull()
    expect(classesOf(words as Element)).toContain("font-mono")
  })

  it("keeps the full-page editor's controls quiet", () => {
    for (const button of bar(false)) {
      const classes = classesOf(button)
      expect(classes, button.getAttribute("aria-label") ?? "").not.toContain("border-border")
      expect(classes).not.toContain("h-8")
    }
  })

  it("draws both changed-on-disk actions as outlined dialog buttons in the dialog, and quiet or small outside it", () => {
    for (const state of ["changed", "deleted"] as const) {
      for (const inDialog of [true, false]) {
        render(
          <FileDiskBanner
            state={state}
            path="a.ts"
            dirty
            inDialog={inDialog}
            onReload={() => {}}
            onDismiss={() => {}}
            onCloseTab={() => {}}
          />,
        )
        const names = state === "deleted" ? ["Close tab", "Keep it open"] : ["Reload from disk", "Keep mine"]
        for (const name of names) {
          const classes = classesOf(screen.getByRole("button", { name }))
          const where = `${name} (${state}, ${inDialog ? "dialog" : "full page"})`
          if (inDialog) {
            expect(classes, where).toEqual(expect.arrayContaining(OUTLINED_AT_DIALOG_HEIGHT))
          } else {
            expect(classes, where).toContain("h-7")
            expect(classes, where).not.toContain("h-8")
          }
        }
        if (!inDialog) {
          expect(classesOf(screen.getByRole("button", { name: names[1] })), "the dismiss is quiet outside the dialog").not.toContain("border-border")
        }
        cleanup()
      }
    }
  })
})
