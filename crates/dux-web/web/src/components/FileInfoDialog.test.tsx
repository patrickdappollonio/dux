// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react"

import { FileInfoDialog } from "./FileInfoDialog"
import type { WorktreeEntryInfo } from "@/lib/fileInfo"
import { agentRoot } from "@/lib/editorRoot"
import { chip } from "@/lib/prose"
import { holdCloseAnimations } from "@/test/closeAnimation"
import { duxAnswer } from "@/test/duxAnswer"

const notifyWarningMock = vi.fn()
vi.mock("@/lib/notify", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/notify")>()),
  notifyWarning: (...args: unknown[]) => notifyWarningMock(...args),
}))

const FILE_INFO: WorktreeEntryInfo = {
  path: "src/main.rs",
  kind: "file",
  size: 2048,
  modified: "2026-02-03T04:05:06Z",
  mode: "644",
  permissions: "rw-r--r--",
  symlink_target: null,
  git: { state: "changed", staged: null, unstaged: "M" },
}

// Fake ONLY the network: the real component, the real fileApi, the real
// formatters all run.
let calls = 0

function fetchCallCount(): number {
  return calls
}

function stubFetch(
  respond: () => Response | { status: number; body?: unknown; text?: string },
) {
  calls = 0
  vi.stubGlobal(
    "fetch",
    vi.fn(() => {
      calls += 1
      const r = respond()
      if (r instanceof Response) return Promise.resolve(r)
      return Promise.resolve({
        ok: r.status >= 200 && r.status < 300,
        status: r.status,
        json: () => Promise.resolve(r.body),
        text: () => Promise.resolve(r.text ?? ""),
      } as unknown as Response)
    }),
  )
}

beforeEach(() => {
  notifyWarningMock.mockClear()
  stubFetch(() => ({ status: 200, body: FILE_INFO }))
})

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

describe("FileInfoDialog", () => {
  it("reports every field the panel promises", async () => {
    render(
      <FileInfoDialog
        root={agentRoot("s1")}
        target={{ path: "src/main.rs" }}
        onClose={() => {}}
      />,
    )
    await waitFor(() => screen.getByText("rw-r--r--"))
    expect(screen.getAllByText("src/main.rs").length).toBeGreaterThan(0)
    expect(screen.getByText("File")).toBeTruthy()
    expect(screen.getByText("2.0 KiB (2,048 bytes)")).toBeTruthy()
    expect(screen.getByText("rw-r--r--")).toBeTruthy()
    expect(screen.getByText("644")).toBeTruthy()
    expect(screen.getByText("Modified, not staged")).toBeTruthy()
    // The modified row renders a real timestamp, not the placeholder.
    expect(screen.queryByText("Unknown")).toBeNull()
  })

  it("shows a folder with no size and git's folder caveat", async () => {
    stubFetch(() => ({
      status: 200,
      body: {
        ...FILE_INFO,
        path: "src",
        kind: "dir",
        size: null,
        git: { state: "not_applicable" },
      },
    }))
    render(
      <FileInfoDialog
        root={agentRoot("s1")}
        target={{ path: "src" }}
        onClose={() => {}}
      />,
    )
    await waitFor(() => screen.getByText("Folder"))
    expect(screen.getByText("-")).toBeTruthy()
    expect(screen.getByText(/git tracks files, not folders/i)).toBeTruthy()
  })

  it("names a symlink's target instead of following it", async () => {
    stubFetch(() => ({
      status: 200,
      body: {
        ...FILE_INFO,
        path: "link.txt",
        kind: "symlink",
        symlink_target: "../elsewhere/real.txt",
        git: { state: "clean" },
      },
    }))
    render(
      <FileInfoDialog
        root={agentRoot("s1")}
        target={{ path: "link.txt" }}
        onClose={() => {}}
      />,
    )
    await waitFor(() => screen.getByText("Symbolic link"))
    expect(screen.getByText("../elsewhere/real.txt")).toBeTruthy()
  })

  it("closes itself when its target was already gone at open time", async () => {
    stubFetch(() =>
      duxAnswer(404, { "x-dux-reason": "unknown", "x-dux-subject": "file" }, [
        chip("src/gone.rs"),
        " is not in this folder; it may have been removed or moved.",
      ]),
    )
    const onClose = vi.fn()
    render(
      <FileInfoDialog
        root={agentRoot("s1")}
        target={{ path: "src/gone.rs" }}
        onClose={onClose}
      />,
    )
    await waitFor(() => expect(onClose).toHaveBeenCalled())
  })

  // The journey the panel actually promises: it opened on a file that WAS
  // there, the file was deleted elsewhere (a terminal, another tab), and the
  // user came back to this tab. Regaining focus is the only revalidation
  // signal there is, so without it the panel would describe the file forever.
  it("notices on window focus that its target has since vanished", async () => {
    let gone = false
    stubFetch(() =>
      gone
        ? duxAnswer(404, { "x-dux-reason": "unknown", "x-dux-subject": "file" }, [
            chip("src/main.rs"),
            " is not in this folder; it may have been removed or moved.",
          ])
        : { status: 200, body: FILE_INFO },
    )
    const onClose = vi.fn()
    render(
      <FileInfoDialog
        root={agentRoot("s1")}
        target={{ path: "src/main.rs" }}
        onClose={onClose}
      />,
    )
    await waitFor(() => screen.getByText("rw-r--r--"))
    expect(onClose).not.toHaveBeenCalled()

    gone = true
    fireEvent(window, new Event("focus"))
    await waitFor(() => expect(onClose).toHaveBeenCalled())
  })

  // The same signal must not close a panel whose file is still there, or every
  // tab switch would dismiss it.
  it("stays open on window focus while its target is still there", async () => {
    const onClose = vi.fn()
    render(
      <FileInfoDialog
        root={agentRoot("s1")}
        target={{ path: "src/main.rs" }}
        onClose={onClose}
      />,
    )
    await waitFor(() => screen.getByText("rw-r--r--"))
    fireEvent(window, new Event("focus"))
    await waitFor(() => expect(fetchCallCount()).toBe(2))
    expect(onClose).not.toHaveBeenCalled()
    expect(screen.getByText("rw-r--r--")).toBeTruthy()
  })

  // A REFUSED path is a different answer and must stay on screen: silently
  // vanishing would hide the reason.
  it("keeps a refused path on screen with its error", async () => {
    stubFetch(() => ({
      status: 400,
      text: "refusing to access the git directory: .git/config",
    }))
    const onClose = vi.fn()
    render(
      <FileInfoDialog
        root={agentRoot("s1")}
        target={{ path: ".git/config" }}
        onClose={onClose}
      />,
    )
    await waitFor(() =>
      screen.getByText(/refusing to access the git directory/i),
    )
    const alert = screen.getByRole("alert")
    expect(alert.textContent).toBe("refusing to access the git directory: .git/config")
    expect(alert.querySelector("svg")?.getAttribute("aria-hidden")).toBe("true")
    expect(onClose).not.toHaveBeenCalled()
  })

  it("closes and tells dux's sentence with chips once on 404 unknown/file, and keeps non-entry 404 open", async () => {
    const gone = [chip("src/gone.rs"), " is not in this folder; it may have been removed or moved."]
    stubFetch(() =>
      duxAnswer(404, { "x-dux-reason": "unknown", "x-dux-subject": "file" }, gone),
    )
    const onClose = vi.fn()
    const view = render(
      <FileInfoDialog
        root={agentRoot("s1")}
        target={{ path: "src/gone.rs" }}
        onClose={onClose}
      />,
    )
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1))
    expect(notifyWarningMock).toHaveBeenCalledTimes(1)
    expect(notifyWarningMock).toHaveBeenCalledWith(gone)
    view.unmount()

    // A 404 for another subject (session) or a bare 404 must not silently dismiss as a deleted file.
    notifyWarningMock.mockClear()
    const missingSession = ["Agent ", chip("s1"), " is not there."]
    stubFetch(() =>
      duxAnswer(404, { "x-dux-reason": "unknown", "x-dux-subject": "session" }, missingSession),
    )
    const onCloseSession = vi.fn()
    render(
      <FileInfoDialog
        root={agentRoot("s1")}
        target={{ path: "src/main.rs" }}
        onClose={onCloseSession}
      />,
    )
    const alert = await waitFor(() => screen.getByRole("alert"))
    expect(alert.textContent).toBe("Agent s1 is not there.")
    expect(alert.querySelector("code")?.textContent).toBe("s1")
    expect(onCloseSession).not.toHaveBeenCalled()
    expect(notifyWarningMock).not.toHaveBeenCalled()
  })

  it("renders dux's sentence and chips for invalid, refused, in-the-way, and disk failure", async () => {
    for (const [status, headers, sentence, chipText] of [
      [
        400,
        { "x-dux-reason": "invalid", "x-dux-field": "path" },
        [chip(".git/config"), " is inside the ", chip(".git"), " directory."],
        ".git/config",
      ],
      [
        422,
        { "x-dux-reason": "refused" },
        [chip("link.txt"), " is a symbolic link."],
        "link.txt",
      ],
      [
        500,
        { "x-dux-reason": "failed" },
        ["dux could not inspect the entry. Try again; if it keeps happening, dux's log has the details."],
        null,
      ],
    ] as const) {
      stubFetch(() => duxAnswer(status, headers, sentence))
      const onClose = vi.fn()
      const view = render(
        <FileInfoDialog
          root={agentRoot("s1")}
          target={{ path: "src/main.rs" }}
          onClose={onClose}
        />,
      )
      const alert = await waitFor(() => screen.getByRole("alert"))
      if (chipText !== null) {
        expect(alert.querySelector("code")?.textContent).toBe(chipText)
      }
      expect(onClose).not.toHaveBeenCalled()
      view.unmount()
    }
  })
})

describe("FileInfoDialog across opens", () => {
  it("opens again for a path that answered gone before, once the file is back", async () => {
    let gone = true
    stubFetch(() =>
      gone
        ? duxAnswer(404, { "x-dux-reason": "unknown", "x-dux-subject": "file" }, [
            chip("src/main.rs"),
            " is not in this folder; it may have been removed or moved.",
          ])
        : { status: 200, body: FILE_INFO },
    )
    const onClose = vi.fn()
    const root = agentRoot("s1")
    const view = render(
      <FileInfoDialog root={root} target={{ path: "src/main.rs" }} onClose={onClose} />,
    )
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1))
    view.rerender(<FileInfoDialog root={root} target={null} onClose={onClose} />)
    await waitFor(() => expect(document.querySelector('[data-slot="dialog-content"]')).toBeNull())

    gone = false
    view.rerender(<FileInfoDialog root={root} target={{ path: "src/main.rs" }} onClose={onClose} />)
    await waitFor(() => screen.getByText("rw-r--r--"))
    expect(onClose).toHaveBeenCalledTimes(1)
  })

  it("keeps the facts it showed while it closes", async () => {
    const root = agentRoot("s1")
    const view = render(
      <FileInfoDialog root={root} target={{ path: "src/main.rs" }} onClose={() => {}} />,
    )
    await waitFor(() => screen.getByText("rw-r--r--"))
    holdCloseAnimations()
    view.rerender(<FileInfoDialog root={root} target={null} onClose={() => {}} />)
    expect(screen.getByText("rw-r--r--")).toBeTruthy()
    expect(screen.getByRole("heading", { hidden: true }).textContent).toBe("main.rs")
  })
})

