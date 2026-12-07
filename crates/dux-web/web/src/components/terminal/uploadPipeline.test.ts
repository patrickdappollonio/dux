// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { act, renderHook } from "@testing-library/react"

import type { Terminal } from "@xterm/xterm"

import type { PtySocket } from "@/lib/ptySocket"

import type { ConnectionIdentity, OwnershipVerdict } from "./channels"
import type { LiveSettings, TerminalLiveSettings } from "./liveValues"
import { useUploadPipeline } from "./uploadPipeline"

// The pane's own filedrop and clipboard suites drive this end to end through
// real drag and paste events; these pin the pipeline's OWN decisions, the ones
// that are about sequencing rather than about the DOM: which sink is chosen,
// when its availability is re-asked, what the request carries, and that a batch
// always ends in exactly one report.
const { uploads, toasts, attachers, refusals } = vi.hoisted(() => ({
  uploads: [] as { name: string; opts: { pty: string; conn: string | null } }[],
  toasts: [] as { kind: string; id: string | undefined; text: string; prose: unknown }[],
  attachers: new Set<string>(),
  refusals: new Map<string, Error>(),
}))
vi.mock("@/lib/fileDropApi", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/fileDropApi")>()
  return {
    ...actual,
    uploadDroppedFile: async (
      file: File,
      opts: { pty: string; conn: (() => string | null) | null },
    ) => {
      uploads.push({ name: file.name, opts: { pty: opts.pty, conn: opts.conn?.() ?? null } })
      const refusal = refusals.get(file.name)
      if (refusal !== undefined) throw refusal
      return {
        requested_name: file.name,
        saved_name: file.name,
        path: `/tmp/uploads/${file.name}`,
        folder_label: "~/uploads",
      }
    },
  }
})
vi.mock("@/lib/notify", () => ({
  notify: (_tone: string, m: unknown, o?: { id?: string }) =>
    toasts.push({ kind: "final", id: o?.id, text: JSON.stringify(m), prose: m }),
  notifyBusy: (m: unknown, o?: { id?: string }) =>
    toasts.push({ kind: "busy", id: o?.id, text: JSON.stringify(m), prose: m }),
  notifyError: (m: unknown, o?: { id?: string }) =>
    toasts.push({ kind: "error", id: o?.id, text: JSON.stringify(m), prose: m }),
}))
vi.mock("@/lib/attachRegistry", () => ({
  registerAttachCapability: (id: string) => {
    attachers.add(id)
    return () => attachers.delete(id)
  },
}))

class TermFake {
  pasted: string[] = []
  paste(text: string) {
    this.pasted.push(text)
  }
}

function file(name: string): File {
  return new File(["x"], name, { type: "text/plain" })
}

function setup(
  opts: {
    kind?: "agent" | "terminal"
    owner?: boolean
    open?: boolean
    composeActive?: boolean
  } = {},
) {
  const term = new TermFake()
  const pty = { isOpen: opts.open ?? true }
  const drafted: string[] = []
  const compose = document.createElement("textarea")
  let owner = opts.owner ?? true
  const ownership: OwnershipVerdict = {
    read: () => owner,
    write: (v) => {
      owner = v
    },
  }
  const connId: ConnectionIdentity = {
    read: () => "conn-1",
    write: () => {},
  }
  const live = {
    current: {
      composeActive: opts.composeActive ?? false,
      configuredDropPaste: undefined,
      launchedDropPaste: undefined,
      providerName: "claude",
      fileDropEnabled: true,
      pastedTextChars: 0,
    } as TerminalLiveSettings,
  } as LiveSettings
  const composeInputRef = {
    current: (opts.composeActive
      ? compose
      : null) as HTMLTextAreaElement | null,
  }
  const view = renderHook(() =>
    useUploadPipeline({
      id: "p1",
      row: "agent:s1",
      kind: opts.kind ?? "agent",
      live,
      ownership,
      connId,
      termRef: { current: term as unknown as Terminal },
      ptyRef: { current: pty as unknown as PtySocket },
      composeInputRef,
      insertComposeText: (t) => drafted.push(t),
      openFilePicker: async () => [],
      isOwner: opts.owner ?? true,
      phoneDevice: false,
      fileDropEnabled: true,
      rowSubject: "agent",
      rowDriver: () => "Firefox on Linux",
    }),
  )
  return {
    view,
    term,
    pty,
    drafted,
    live,
    composeInputRef,
    setOwner: (v: boolean) => {
      owner = v
    },
  }
}

beforeEach(() => {
  uploads.length = 0
  toasts.length = 0
  attachers.clear()
  refusals.clear()
})
afterEach(() => {
  document.body.innerHTML = ""
})

describe("which sink a path lands in", () => {
  it("is the terminal while no compose box is up, and it pastes through xterm", async () => {
    const { view, term } = setup()
    await act(async () => {
      await view.result.current.runUpload(
        [file("a.txt")],
        view.result.current.activeUploadSink(),
      )
    })
    expect(term.pasted).toHaveLength(1)
    expect(term.pasted[0]).toContain("/tmp/uploads/a.txt")
  })

  it("is the DRAFT while the compose box is the typing surface, and writes nothing to the PTY", async () => {
    const { view, term, drafted } = setup({ composeActive: true })
    await act(async () => {
      await view.result.current.runUpload(
        [file("a.txt")],
        view.result.current.activeUploadSink(),
      )
    })
    expect(term.pasted).toEqual([])
    expect(drafted).toHaveLength(1)
  })
})

describe("the sequential batch", () => {
  it("finishes each upload and delivers its path before the next one starts", async () => {
    const { view, term } = setup()
    await act(async () => {
      await view.result.current.runUpload(
        [file("a.txt"), file("b.txt")],
        view.result.current.activeUploadSink(),
      )
    })
    expect(uploads.map((u) => u.name)).toEqual(["a.txt", "b.txt"])
    // An AGENT with no configured form gets the bare path; the per-provider
    // forms and the shell-safe TERMINAL form are pinned in `lib/fileDrop`.
    expect(term.pasted.map((p) => p.trim())).toEqual([
      "/tmp/uploads/a.txt",
      "/tmp/uploads/b.txt",
    ])
  })

  it("keeps going when dux refuses one file for being too large, and names it", async () => {
    const { FileDropApiError } = await import("@/lib/fileDropApi")
    refusals.set(
      "big.png",
      new FileDropApiError("the file is over the 1 MiB limit", 413, "too-large"),
    )
    const { view, term } = setup()
    await act(async () => {
      await view.result.current.runUpload(
        [file("big.png"), file("b.txt")],
        view.result.current.activeUploadSink(),
      )
    })
    expect(uploads.map((u) => u.name)).toEqual(["big.png", "b.txt"])
    expect(term.pasted).toHaveLength(1)
    const final = toasts.filter((t) => t.kind === "final").at(-1)!
    expect(final.text).toContain("big.png")
    expect(final.text).toContain("over the 1 MiB limit")
    expect(term.pasted[0]).toContain("/tmp/uploads/b.txt")
  })

  it("stops the batch when dux says the terminal is unknown, naming the skipped files together", async () => {
    const { FileDropApiError } = await import("@/lib/fileDropApi")
    const { answerRead } = await import("@/lib/jsonRequest")
    const { proseText } = await import("@/lib/prose")
    const unknown = "nothing on this server answers to p1, so there was nowhere to put the file."
    refusals.set(
      "a.png",
      new FileDropApiError(unknown, 404, "unknown", {
        ...answerRead(null),
        kind: "wrong",
        reason: "unknown",
        subject: "terminal",
        said: unknown,
      }),
    )
    const { view, term } = setup()
    await act(async () => {
      await view.result.current.runUpload(
        [file("a.png"), file("b.png"), file("c.png")],
        view.result.current.activeUploadSink(),
      )
    })
    expect(uploads.map((u) => u.name)).toEqual(["a.png"])
    expect(term.pasted).toEqual([])
    const final = toasts.filter((t) => t.kind === "final").at(-1)!
    const message = proseText(final.prose as Parameters<typeof proseText>[0])
    expect(message.split(unknown.slice(0, -1))).toHaveLength(2)
    expect(message).toContain("b.png, c.png (not sent, for the same reason)")
  })

  it("stops the batch when another device holds the terminal, naming the skipped files together", async () => {
    const { FileDropApiError } = await import("@/lib/fileDropApi")
    const { answerRead } = await import("@/lib/jsonRequest")
    const { proseText } = await import("@/lib/prose")
    const held =
      "Another device is driving this terminal, so the path could not be pasted. Take over input and drop the file again."
    refusals.set(
      "a.png",
      new FileDropApiError(held, 423, "driven", {
        ...answerRead(null),
        kind: "driven",
        reason: "driven",
        said: held,
      }),
    )
    const { view, term } = setup()
    await act(async () => {
      await view.result.current.runUpload(
        [file("a.png"), file("b.png"), file("c.png")],
        view.result.current.activeUploadSink(),
      )
    })
    expect(uploads.map((u) => u.name)).toEqual(["a.png"])
    expect(term.pasted).toEqual([])
    const final = toasts.filter((t) => t.kind === "final").at(-1)!
    const message = proseText(final.prose as Parameters<typeof proseText>[0])
    expect(message.split(held.slice(0, -1))).toHaveLength(2)
    expect(message).toContain("b.png, c.png (not sent, for the same reason)")
  })

  it("keeps going through all five files when the middle one cannot get a free name", async () => {
    const { FileDropApiError } = await import("@/lib/fileDropApi")
    const { answerRead } = await import("@/lib/jsonRequest")
    const { proseText } = await import("@/lib/prose")
    const noName =
      "dux could not find a free name for this file in that folder, so nothing was saved."
    refusals.set(
      "f3.png",
      new FileDropApiError(noName, 422, "refused", {
        ...answerRead(null),
        kind: "wrong",
        reason: "refused",
        said: noName,
      }),
    )
    const { view, term } = setup()
    await act(async () => {
      await view.result.current.runUpload(
        ["f1.png", "f2.png", "f3.png", "f4.png", "f5.png"].map(file),
        view.result.current.activeUploadSink(),
      )
    })
    expect(uploads.map((u) => u.name)).toEqual([
      "f1.png",
      "f2.png",
      "f3.png",
      "f4.png",
      "f5.png",
    ])
    expect(term.pasted.map((p) => p.trim())).toEqual([
      "/tmp/uploads/f1.png",
      "/tmp/uploads/f2.png",
      "/tmp/uploads/f4.png",
      "/tmp/uploads/f5.png",
    ])
    const final = toasts.filter((t) => t.kind === "final").at(-1)!
    const message = proseText(final.prose as Parameters<typeof proseText>[0])
    expect(message).toContain("Saved 4 of 5 files")
    expect(message).toContain(`Refused: f3.png (${noName.slice(0, -1)})`)
  })

  it("tries all five files when file drop is switched off and reports the sentence once", async () => {
    const { FileDropApiError } = await import("@/lib/fileDropApi")
    const { answerRead } = await import("@/lib/jsonRequest")
    const { chip, proseText } = await import("@/lib/prose")
    const switchedOff = [
      "File drop is switched off on this server. Set ",
      chip("[server] file_drop_max_bytes"),
      " in ",
      chip("config.toml"),
      " to a size in bytes and restart to turn it back on.",
    ]
    const err = new FileDropApiError(proseText(switchedOff), 422, "refused", {
      ...answerRead(null),
      kind: "wrong",
      reason: "refused",
      said: switchedOff,
    })
    const names = ["f1.png", "f2.png", "f3.png", "f4.png", "f5.png"]
    for (const name of names) refusals.set(name, err)
    const { view, term } = setup()
    await act(async () => {
      await view.result.current.runUpload(
        names.map(file),
        view.result.current.activeUploadSink(),
      )
    })
    expect(uploads.map((u) => u.name)).toEqual(names)
    expect(term.pasted).toEqual([])
    const final = toasts.filter((t) => t.kind === "final").at(-1)!
    const message = proseText(final.prose as Parameters<typeof proseText>[0])
    expect(message.split("File drop is switched off on this server")).toHaveLength(2)
    expect(message).toContain(
      "f1.png, f2.png, f3.png, f4.png, f5.png (File drop is switched off on this server. Set [server] file_drop_max_bytes in config.toml to a size in bytes and restart to turn it back on)",
    )
  })

  it("puts the spinner and the report on ONE id, so the final replaces it", async () => {
    const { view } = setup()
    await act(async () => {
      await view.result.current.runUpload(
        [file("a.txt"), file("b.txt")],
        view.result.current.activeUploadSink(),
      )
    })
    const ids = new Set(toasts.map((t) => t.id))
    expect(ids.size).toBe(1)
    expect(toasts.filter((t) => t.kind === "final")).toHaveLength(1)
  })

  it("mints a NEW id per batch, so a second drop cannot bury the first's report", async () => {
    const { view } = setup()
    await act(async () => {
      await view.result.current.runUpload(
        [file("a.txt")],
        view.result.current.activeUploadSink(),
      )
    })
    const first = toasts.at(-1)?.id
    toasts.length = 0
    await act(async () => {
      await view.result.current.runUpload(
        [file("b.txt")],
        view.result.current.activeUploadSink(),
      )
    })
    expect(toasts.at(-1)?.id).not.toBe(first)
  })
})

describe("availability, re-asked immediately before each delivery", () => {
  it("strands the rest of a batch when ownership moves mid-upload", async () => {
    const { view, term, setOwner } = setup()
    const sink = view.result.current.activeUploadSink()
    const guarded = {
      ...sink,
      unavailable: () => {
        // Ownership moves after the first file has been delivered.
        if (term.pasted.length >= 1) setOwner(false)
        return sink.unavailable()
      },
    }
    await act(async () => {
      await view.result.current.runUpload([file("a.txt"), file("b.txt")], guarded)
    })
    // Both were SAVED; only the first was sent.
    expect(uploads).toHaveLength(2)
    expect(term.pasted).toHaveLength(1)
  })

  it("does not claim a paste when the socket has closed", async () => {
    const { view, term } = setup({ open: false })
    await act(async () => {
      await view.result.current.runUpload(
        [file("a.txt")],
        view.result.current.activeUploadSink(),
      )
    })
    expect(uploads).toHaveLength(1)
    expect(term.pasted).toEqual([])
  })

  it("strands the file rather than falling back when the compose box goes away", async () => {
    const { view, term, drafted, composeInputRef } = setup({
      composeActive: true,
    })
    const sink = view.result.current.activeUploadSink()
    composeInputRef.current = null
    await act(async () => {
      await view.result.current.runUpload([file("a.txt")], sink)
    })
    expect(drafted).toEqual([])
    // Deliberately NOT a fallback to the terminal: the toast's wording was
    // fixed when the sink was chosen at the gesture.
    expect(term.pasted).toEqual([])
  })
})

describe("the upload request", () => {
  it("carries the TERMINAL socket's own connection id, not the events one", async () => {
    const { view } = setup()
    await act(async () => {
      await view.result.current.runUpload(
        [file("a.txt")],
        view.result.current.activeUploadSink(),
      )
    })
    expect(uploads[0].opts).toEqual({ pty: "p1", conn: "conn-1" })
  })
})

describe("the drag gate", () => {
  it("refuses a drag that carries no files", () => {
    const { view } = setup()
    const e = {
      dataTransfer: { types: ["text/plain"] },
    } as unknown as React.DragEvent
    expect(view.result.current.paneAcceptsFileDrag(e)).toBe(false)
  })

  it("accepts a file drag for the input owner", () => {
    const { view } = setup()
    const e = { dataTransfer: { types: ["Files"] } } as unknown as React.DragEvent
    expect(view.result.current.paneAcceptsFileDrag(e)).toBe(true)
  })
})

describe("a drop on a pane whose row another device took meanwhile", () => {
  it("is refused here, naming the device, and nothing is uploaded", async () => {
    const { registerPaneCover } = await import("@/lib/paneCover")
    const retire = registerPaneCover("p1", "card", { row: "agent:s1", driver: "other" })
    try {
      const { view, term } = setup({ owner: false })
      await act(async () => {
        await view.result.current.runUpload(
          [file("a.txt"), file("b.txt")],
          view.result.current.activeUploadSink(),
        )
      })
      expect(uploads).toEqual([])
      expect(term.pasted).toEqual([])
      const report = toasts.filter((t) => t.kind === "final").at(-1)?.text ?? ""
      expect(report).toContain("this agent is active on Firefox on Linux")
      expect(report).toContain("not sent, for the same reason")
    } finally {
      retire()
    }
  })
})

describe("a drop made while this page's take-over of the row is in flight", () => {
  it("is taken by a pane still under its card, and lands once that pane hears it drives", async () => {
    const flight = await import("@/lib/takeoverFlight")
    const landed = flight.beginTakeoverFlight("agent:s1")
    const { view, term, setOwner } = setup({ owner: false })
    const drag = { dataTransfer: { types: ["Files"] } } as unknown as React.DragEvent
    expect(view.result.current.paneAcceptsFileDrag(drag)).toBe(true)
    const drop = view.result.current.runUpload(
      [file("a.txt")],
      view.result.current.activeUploadSink(),
    )
    landed(true)
    setTimeout(() => setOwner(true), 120)
    await act(async () => {
      await drop
    })
    expect(term.pasted).toHaveLength(1)
  })

  it("waits once for the whole drop, says another device took the row back, and leaves no timer", async () => {
    vi.useFakeTimers()
    try {
      const flight = await import("@/lib/takeoverFlight")
      const { registerPaneCover } = await import("@/lib/paneCover")
      const landed = flight.beginTakeoverFlight("agent:s1")
      const { view, term } = setup({ owner: false })
      let done = false
      const drop = view.result.current
        .runUpload([file("a.txt"), file("b.txt")], view.result.current.activeUploadSink())
        .then(() => {
          done = true
        })
      landed(true)
      const retire = registerPaneCover("p1", "card", { row: "agent:s1", driver: "other" })
      await act(async () => {
        await vi.advanceTimersByTimeAsync(flight.TAKEOVER_WAIT_MS + 100)
      })
      expect(done).toBe(true)
      await drop
      retire()
      expect(term.pasted).toEqual([])
      const report = toasts.filter((t) => t.kind === "final").at(-1)?.text ?? ""
      expect(report).toContain("another device took over input")
      expect(report).not.toContain("had not reached this pane")
    } finally {
      vi.useRealTimers()
    }
  })

  it("stops waiting when the pane goes away", async () => {
    vi.useFakeTimers()
    try {
      const flight = await import("@/lib/takeoverFlight")
      const landed = flight.beginTakeoverFlight("agent:s1")
      const { view } = setup({ owner: false })
      const drop = view.result.current.runUpload(
        [file("a.txt")],
        view.result.current.activeUploadSink(),
      )
      landed(true)
      await act(async () => {
        await vi.advanceTimersByTimeAsync(100)
      })
      view.unmount()
      await act(async () => {
        await vi.advanceTimersByTimeAsync(0)
        await drop
      })
      expect(vi.getTimerCount()).toBe(0)
    } finally {
      vi.useRealTimers()
    }
  })
})

describe("a paste or a pick made while this page's take-over of the row is in flight", () => {
  it("takes an image paste on a pane still under its card", async () => {
    const flight = await import("@/lib/takeoverFlight")
    const landed = flight.beginTakeoverFlight("agent:s1")
    const { view, setOwner } = setup({ owner: false })
    const image = new File([new Uint8Array([1])], "clip.png", { type: "image/png" })
    const event = {
      clipboardData: {
        items: [{ kind: "file", type: "image/png", getAsFile: () => image }],
        types: ["image/png"],
        getData: () => "",
      },
      preventDefault: () => {},
      stopPropagation: () => {},
    } as unknown as ClipboardEvent
    act(() => view.result.current.onClipboardPaste(event))
    expect(toasts.filter((t) => t.kind === "error")).toEqual([])
    landed(true)
    setOwner(true)
    await vi.waitFor(() => expect(uploads.map((u) => u.name)).toEqual(["clip.png"]))
  })

  it("offers the picker on a pane still under its card", async () => {
    const flight = await import("@/lib/takeoverFlight")
    setup({ owner: false })
    expect(attachers.has("p1")).toBe(false)
    let landed: (ok: boolean) => void = () => {}
    act(() => {
      landed = flight.beginTakeoverFlight("agent:s1")
    })
    expect(attachers.has("p1")).toBe(true)
    act(() => landed(false))
    expect(attachers.has("p1")).toBe(false)
  })
})

describe("pre-send size and switched-off checks in uploadPipeline", () => {
  it("refuses an oversize file before sending while uploading smaller files in the same drop", async () => {
    const { proseText } = await import("@/lib/prose")
    const { view, live, term } = setup()
    live.current.fileDropMaxBytes = 10
    const big = new File([new Uint8Array(20)], "huge.bin")
    const small = new File([new Uint8Array(5)], "ok.txt")

    await act(async () => {
      await view.result.current.runUpload(
        [big, small],
        view.result.current.activeUploadSink(),
      )
    })

    expect(uploads.map((u) => u.name)).toEqual(["ok.txt"])
    expect(term.pasted).toEqual(["/tmp/uploads/ok.txt "])
    const final = toasts.filter((t) => t.kind === "final").at(-1)!
    const message = proseText(final.prose as Parameters<typeof proseText>[0])
    expect(message).toContain("Saved 1 of 2 files")
    expect(message).toContain("sent its path")
    expect(message).toContain("huge.bin")
    expect(message).toContain("10 B")
    expect(message).toContain("[server] file_drop_max_bytes")
  })

  it("refuses dropped files before sending when file drop is switched off", async () => {
    const { proseText } = await import("@/lib/prose")
    const { view, live, term } = setup()
    live.current.fileDropMaxBytes = 0
    live.current.fileDropEnabled = false

    await act(async () => {
      await view.result.current.runUpload(
        [file("a.png"), file("b.png")],
        view.result.current.activeUploadSink(),
      )
    })

    expect(uploads).toEqual([])
    expect(term.pasted).toEqual([])
    const final = toasts.filter((t) => t.kind === "final").at(-1)!
    const message = proseText(final.prose as Parameters<typeof proseText>[0])
    expect(message).toContain("a.png, b.png")
    expect(message).toContain("switched off")
    expect(message).toContain("[server] file_drop_max_bytes")
  })
})
