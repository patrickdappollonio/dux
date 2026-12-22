// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest"
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react"

import { calloutAround } from "@/test/callout"
import { DeleteEntryDialog } from "./DeleteEntryDialog"

afterEach(() => {
  cleanup()
})

describe("DeleteEntryDialog", () => {
  it("Cancel has autoFocus", async () => {
    render(
      <DeleteEntryDialog
        target={{ path: "a.ts", isDir: false }}
        onClose={() => {}}
        onConfirm={() => {}}
      />,
    )
    const cancel = screen.getByRole("button", { name: "Cancel" })
    await waitFor(() => expect(document.activeElement).toBe(cancel))
  })

  it("the confirm button is styled destructive", () => {
    render(
      <DeleteEntryDialog
        target={{ path: "a.ts", isDir: false }}
        onClose={() => {}}
        onConfirm={() => {}}
      />,
    )
    const confirm = screen.getByRole("button", { name: "Delete" })
    expect(confirm.className).toContain("destructive")
  })

  it("folder copy mentions recursive deletion of everything inside", () => {
    render(
      <DeleteEntryDialog
        target={{ path: "src", isDir: true }}
        onClose={() => {}}
        onConfirm={() => {}}
      />,
    )
    expect(screen.getByText(/everything inside/i)).toBeTruthy()
    expect(screen.getByText(/recursive/i)).toBeTruthy()
  })

  it("copy states the deletion is permanent and cannot be undone", () => {
    render(
      <DeleteEntryDialog
        target={{ path: "a.ts", isDir: false }}
        onClose={() => {}}
        onConfirm={() => {}}
      />,
    )
    expect(screen.getByText(/permanently deleted/i)).toBeTruthy()
    expect(screen.getByText(/cannot be undone/i)).toBeTruthy()
  })

  // What is destroyed is said in the shared callout, red; it is there when the
  // dialog opens, so it is a note and not an alert.
  it("says what is deleted in a danger callout, for a file and for a folder", () => {
    for (const isDir of [false, true]) {
      render(
        <DeleteEntryDialog target={{ path: "a", isDir }} onClose={() => {}} onConfirm={() => {}} />,
      )
      const read = calloutAround(screen.getByText(/cannot be undone/i))
      expect(read?.tone).toBe("danger")
      expect(read?.role).toBe("note")
      expect(read?.element.textContent).toContain("There is no trash on the server.")
      cleanup()
    }
  })

  it("Delete fires onConfirm", () => {
    const onConfirm = vi.fn()
    render(
      <DeleteEntryDialog
        target={{ path: "a.ts", isDir: false }}
        onClose={() => {}}
        onConfirm={onConfirm}
      />,
    )
    fireEvent.click(screen.getByRole("button", { name: "Delete" }))
    expect(onConfirm).toHaveBeenCalled()
  })

  // An in-flight save must block deleting the same path, the same
  // way RenameEntryDialog's `isDirty` gate blocks a dirty rename.
  describe("blockedBySave", () => {
    it("disables Delete and does not fire onConfirm when clicked", () => {
      const onConfirm = vi.fn()
      render(
        <DeleteEntryDialog
          target={{ path: "a.ts", isDir: false }}
          blockedBySave
          onClose={() => {}}
          onConfirm={onConfirm}
        />,
      )
      const confirm = screen.getByRole("button", { name: "Delete" })
      expect(confirm.hasAttribute("disabled")).toBe(true)
      fireEvent.click(confirm)
      expect(onConfirm).not.toHaveBeenCalled()
    })

    it("shows a blocking note instead of the usual destructive warning", () => {
      render(
        <DeleteEntryDialog
          target={{ path: "a.ts", isDir: false }}
          blockedBySave
          onClose={() => {}}
          onConfirm={() => {}}
        />,
      )
      expect(screen.getByText(/currently being saved/i)).toBeTruthy()
      expect(screen.queryByText(/permanently deleted/i)).toBeNull()
    })

    // Waiting loses nothing, so the refusal is a caution, yellow.
    it("says the wait in a warning callout", () => {
      render(
        <DeleteEntryDialog
          target={{ path: "a.ts", isDir: false }}
          blockedBySave
          onClose={() => {}}
          onConfirm={() => {}}
        />,
      )
      const read = calloutAround(screen.getByText(/currently being saved/i))
      expect(read?.tone).toBe("warning")
      expect(read?.role).toBe("note")
    })

    it("Cancel still closes normally while blocked", () => {
      const onClose = vi.fn()
      render(
        <DeleteEntryDialog
          target={{ path: "a.ts", isDir: false }}
          blockedBySave
          onClose={onClose}
          onConfirm={() => {}}
        />,
      )
      fireEvent.click(screen.getByRole("button", { name: "Cancel" }))
      expect(onClose).toHaveBeenCalled()
    })
  })
})
