// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest"
import { cleanup, render, screen } from "@testing-library/react"

import { calloutAround } from "@/test/callout"
import { ConfirmReloadFileDialog } from "./ConfirmReloadFileDialog"
import { ConfirmReopenEncodingDialog } from "./ConfirmReopenEncodingDialog"
import { SaveConflictDialog } from "./SaveConflictDialog"

// What the editor's confirms say about losing the buffer is said in the shared
// callout, red, standing (a note, not announced as an alert when they open).
// Facts that lose nothing stay outside it as plain text.
afterEach(cleanup)

const noop = () => {}

function saveConflict(deleted: boolean) {
  render(
    <SaveConflictDialog
      target={{ tabId: "t", path: "src/a.ts", body: "x", encoding: "utf-8", deleted } as never}
      onOverwrite={noop}
      onReload={noop}
      onClose={noop}
    />,
  )
}

describe("the save conflict", () => {
  it("warns in a danger callout that both choices replace something, and keeps the fact outside it", () => {
    saveConflict(false)
    const read = calloutAround(screen.getByText(/Saving anyway replaces whatever is on disk now/))
    expect(read?.tone).toBe("danger")
    expect(read?.role).toBe("note")
    expect(read?.element.textContent).toContain("reloading replaces what you typed.")
    expect(read?.element.textContent).not.toContain("so nothing was saved")
    expect(calloutAround(screen.getByText(/so nothing was saved/))).toBeNull()
  })

  // Writing it back creates a file and cancelling keeps the text: nothing is
  // lost, so what the confirm would do is a caution, and what happened is plain
  // text, as in the changed case.
  it("states the fact outside the callout and cautions in a warning callout when the file is gone", () => {
    saveConflict(true)
    const read = calloutAround(screen.getByText(/write your\s+version back as a new file/))
    expect(read?.tone).toBe("warning")
    expect(read?.role).toBe("note")
    expect(read?.element.textContent).toContain("cancel and keep the text here.")
    expect(read?.element.textContent).not.toContain("so nothing was saved")
    expect(calloutAround(screen.getByText(/was deleted\s+after you opened it, so nothing was saved/))).toBeNull()
  })
})

describe("the reload and reopen confirms", () => {
  it("reload says the edits cannot be recovered in a danger callout, after the plain fact", () => {
    render(
      <ConfirmReloadFileDialog
        target={{ tabId: "t", path: "src/a.ts" }}
        present
        onClose={noop}
        onConfirm={noop}
      />,
    )
    const read = calloutAround(screen.getByText(/cannot be recovered/))
    expect(read?.tone).toBe("danger")
    expect(read?.role).toBe("note")
    expect(read?.element.textContent).toContain("Reloading replaces everything you have typed here")
    expect(calloutAround(screen.getByText(/changed on disk\./))).toBeNull()
  })

  it("reopen says the edits cannot be recovered in a danger callout", () => {
    render(
      <ConfirmReopenEncodingDialog
        target={{ tabId: "t", path: "src/a.ts", encoding: "windows-1252", label: "Windows-1252" }}
        present
        onClose={noop}
        onConfirm={noop}
      />,
    )
    const read = calloutAround(screen.getByText(/cannot be recovered/))
    expect(read?.tone).toBe("danger")
    expect(read?.role).toBe("note")
    expect(read?.element.textContent).toContain("as Windows-1252 reads it again from disk")
  })
})
