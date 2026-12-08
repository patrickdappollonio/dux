import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

import { answerRead } from "./jsonRequest"
import { chip } from "./prose"
import type { ChangedFileView } from "./types"

const fetchFolderChildren = vi.hoisted(() =>
  vi.fn<
    (
      sessionId: string,
      dir: string,
      side: "staged" | "unstaged",
      signal?: AbortSignal,
    ) => Promise<{ dir: string; side: string; children: ChangedFileView[] }>
  >(),
)
vi.mock("./changesApi", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./changesApi")>()
  return { ...actual, fetchFolderChildren }
})

const {
  expansionsFor,
  reconcileFolders,
  refreshAllExpandedFolders,
  resetExpansionsForTests,
  retryFolderChildren,
  toggleFolder,
} = await import("./changesExpansion")
const { ChangesFetchAborted, ChangesFetchError } = await import("./changesApi")
const { folderKey } = await import("./changesTree")

function file(path: string): ChangedFileView {
  return { path, status: "??", additions: 0, deletions: 0, binary: false, diff_excluded: false }
}
function folder(path: string, count: number, fingerprint = "f"): ChangedFileView {
  return { ...file(path), kind: "directory", file_count: count, fingerprint }
}

// A request the test answers when it wants to, and that rejects as a real one
// does when its signal aborts.
function pending() {
  let answer!: (children: ChangedFileView[]) => void
  let refuse!: (error: Error) => void
  let signal: AbortSignal | undefined
  fetchFolderChildren.mockImplementationOnce((_s, dir, side, sig) => {
    signal = sig
    return new Promise((resolve, reject) => {
      answer = (children) => resolve({ dir, side, children })
      refuse = reject
      sig?.addEventListener("abort", () => reject(new ChangesFetchAborted()))
    })
  })
  return {
    answer: (children: ChangedFileView[]) => answer(children),
    refuse: (error: Error) => refuse(error),
    aborted: () => signal?.aborted ?? false,
  }
}

const node = (sessionId: string, path: string, section: "staged" | "unstaged" = "unstaged") =>
  expansionsFor(sessionId).get(folderKey(section, path))

beforeEach(() => {
  resetExpansionsForTests()
  fetchFolderChildren.mockReset()
})

afterEach(() => resetExpansionsForTests())

describe("the expansion store", () => {
  it("expands, loads, and remembers per agent", async () => {
    const request = pending()
    toggleFolder("s1", "unstaged", folder("dist", 1))
    expect(node("s1", "dist")).toMatchObject({ loading: true, children: null })
    expect(fetchFolderChildren).toHaveBeenCalledWith(
      "s1",
      "dist",
      "unstaged",
      expect.any(AbortSignal),
    )
    request.answer([file("dist/a.js")])
    await vi.waitFor(() => expect(node("s1", "dist")?.children).toEqual([file("dist/a.js")]))
    expect(expansionsFor("s2").size).toBe(0)
  })

  it("collapsing aborts the request and forgets the folder", async () => {
    const request = pending()
    toggleFolder("s1", "unstaged", folder("dist", 1))
    toggleFolder("s1", "unstaged", folder("dist", 1))
    expect(request.aborted()).toBe(true)
    expect(expansionsFor("s1").size).toBe(0)
  })

  it("shows a first failure with Retry, and retrying asks again", async () => {
    const first = pending()
    toggleFolder("s1", "unstaged", folder("dist", 1))
    first.refuse(new ChangesFetchError("the server went away", 0))
    await vi.waitFor(() => expect(node("s1", "dist")?.error).toBe("the server went away"))

    const second = pending()
    retryFolderChildren("s1", "unstaged", "dist")
    expect(node("s1", "dist")).toMatchObject({ loading: true, error: null })
    second.answer([file("dist/a.js")])
    await vi.waitFor(() => expect(node("s1", "dist")?.children).toHaveLength(1))
  })

  it("refetches quietly when the row moves, superseding the older request", async () => {
    const first = pending()
    toggleFolder("s1", "unstaged", folder("dist", 1, "f1"))
    first.answer([file("dist/a.js")])
    await vi.waitFor(() => expect(node("s1", "dist")?.children).toHaveLength(1))

    const quiet = pending()
    reconcileFolders("s1", [], [folder("dist", 2, "f2")])
    expect(node("s1", "dist")).toMatchObject({
      loading: true,
      children: [file("dist/a.js")],
    })
    const newer = pending()
    reconcileFolders("s1", [], [folder("dist", 3, "f3")])
    expect(quiet.aborted()).toBe(true)

    newer.answer([file("dist/a.js"), file("dist/b.js"), file("dist/c.js")])
    await vi.waitFor(() => expect(node("s1", "dist")?.children).toHaveLength(3))
  })

  it("keeps what is on screen when a quiet refetch fails", async () => {
    const first = pending()
    toggleFolder("s1", "unstaged", folder("dist", 1, "f1"))
    first.answer([file("dist/a.js")])
    await vi.waitFor(() => expect(node("s1", "dist")?.children).toHaveLength(1))

    const quiet = pending()
    reconcileFolders("s1", [], [folder("dist", 2, "f2")])
    quiet.refuse(new ChangesFetchError("busy", 409))
    await vi.waitFor(() => expect(node("s1", "dist")?.loading).toBe(false))
    expect(node("s1", "dist")).toMatchObject({ children: [file("dist/a.js")], error: null })
  })

  it("drops a folder that left the listing and aborts what it was waiting for", () => {
    const request = pending()
    toggleFolder("s1", "unstaged", folder("dist", 1))
    reconcileFolders("s1", [], [file("other")])
    expect(request.aborted()).toBe(true)
    expect(expansionsFor("s1").size).toBe(0)
  })

  it("never cancels a listing still in flight when the next tick refreshes the same folder", async () => {
    const plainDir: ChangedFileView = {
      ...file("data"),
      kind: "directory",
      fingerprint: "fp1",
    }
    const opening = pending()
    toggleFolder("s1", "unstaged", plainDir)
    // A tick arriving while the initial open is still in flight must let it finish.
    refreshAllExpandedFolders("s1")
    expect(opening.aborted()).toBe(false)
    expect(fetchFolderChildren).toHaveBeenCalledTimes(1)
    opening.answer([file("data/a.txt")])
    await vi.waitFor(() => expect(node("s1", "data")?.children).toEqual([file("data/a.txt")]))

    // A second tick while the first tick's listing is still in flight must not cancel it.
    const firstTick = pending()
    refreshAllExpandedFolders("s1")
    expect(fetchFolderChildren).toHaveBeenCalledTimes(2)
    refreshAllExpandedFolders("s1")
    expect(firstTick.aborted()).toBe(false)
    expect(fetchFolderChildren).toHaveBeenCalledTimes(2)

    firstTick.answer([file("data/a.txt"), file("data/b.txt")])
    await vi.waitFor(() =>
      expect(node("s1", "data")?.children).toEqual([file("data/a.txt"), file("data/b.txt")]),
    )
  })

  it("keeps loaded children and retries after Retry-After on 503 unavailable", async () => {
    vi.useFakeTimers()
    try {
      const first = pending()
      toggleFolder("s1", "unstaged", folder("dist", 1, "f1"))
      first.answer([file("dist/a.js")])
      await vi.advanceTimersByTimeAsync(0)
      expect(node("s1", "dist")?.children).toEqual([file("dist/a.js")])

      const quiet = pending()
      reconcileFolders("s1", [], [folder("dist", 2, "f2")])
      quiet.refuse(
        new ChangesFetchError(
          "Could not list the folder right now.",
          503,
          2,
          { ...answerRead(null), kind: "no-answer", reason: "unavailable", retryAfter: 2 },
        ),
      )
      await vi.advanceTimersByTimeAsync(0)
      expect(node("s1", "dist")).toMatchObject({
        children: [file("dist/a.js")],
        refreshError: null,
      })
      expect(fetchFolderChildren).toHaveBeenCalledTimes(2)

      const retried = pending()
      await vi.advanceTimersByTimeAsync(2_000)
      expect(fetchFolderChildren).toHaveBeenCalledTimes(3)
      retried.answer([file("dist/a.js"), file("dist/b.js")])
      await vi.advanceTimersByTimeAsync(0)
      expect(node("s1", "dist")?.children).toEqual([file("dist/a.js"), file("dist/b.js")])
    } finally {
      vi.useRealTimers()
    }
  })

  it("fails immediately with chips on 400 invalid without retrying", async () => {
    const badDir = ["Cannot list ", chip("../x"), " because it is not a plain path."]
    const first = pending()
    toggleFolder("s1", "unstaged", folder("dist", 1))
    first.refuse(
      new ChangesFetchError("Cannot list ../x because it is not a plain path.", 400, null, {
        ...answerRead(null),
        kind: "wrong",
        reason: "invalid",
        field: "dir",
        said: badDir,
      }),
    )
    await vi.waitFor(() => expect(node("s1", "dist")?.error).toEqual(badDir))
    expect(fetchFolderChildren).toHaveBeenCalledTimes(1)
  })
})

// The docs site pre-renders the Changes pane with no browser behind it, where
// React asks the store for a server snapshot. There is no page lifetime to
// remember expansions over on a server, so that snapshot is nothing expanded,
// whatever this module happens to hold.
describe("the expansion store on a server render", () => {
  it("renders with nothing expanded instead of throwing", async () => {
    const { createElement } = await import("react")
    const { renderToString } = await import("react-dom/server")
    const { useExpansions } = await import("./changesExpansion")
    fetchFolderChildren.mockReturnValue(new Promise(() => {}))
    toggleFolder("s1", "unstaged", folder("src", 2))
    expect(expansionsFor("s1").size).toBe(1)
    function Probe() {
      return createElement("span", null, String(useExpansions("s1").size))
    }
    expect(renderToString(createElement(Probe))).toBe("<span>0</span>")
  })
})
