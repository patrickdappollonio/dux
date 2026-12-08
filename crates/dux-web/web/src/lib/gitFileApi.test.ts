import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

import { GitRequestError, git } from "./git"
import { FileApiError, FileConflictError, FileUnmappableError, fileApi } from "./fileApi"
import { agentRoot } from "@/lib/editorRoot"
import { chip } from "./prose"
import { duxAnswer } from "@/test/duxAnswer"

// The git/file mutation clients are nested under the session resource: the
// session id is the `:id` path segment (`/api/v1/sessions/:id/git/*` and
// `/api/v1/sessions/:id/files/*`), and is no longer a body field. These assert
// the URLs the clients hit and the bodies they send.

const fetchMock = vi.fn(async () => {
  return {
    ok: true,
    status: 200,
    json: async () => ({ path: "a.txt", binary: false, content: "x" }),
    text: async () => "",
    headers: { get: () => null },
  } as unknown as Response
})

beforeEach(() => {
  vi.stubGlobal("fetch", fetchMock)
})

afterEach(() => {
  vi.unstubAllGlobals()
  vi.clearAllMocks()
})

describe("git REST client targets /api/v1/sessions/:id/git/*", () => {
  it("stage POSTs the nested path with a body-less session id", async () => {
    await git.stage("s1", "a.txt")
    expect(fetchMock).toHaveBeenCalledWith(
      "/api/v1/sessions/s1/git/stage",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ path: "a.txt" }),
      }),
    )
  })

  it("push POSTs the nested path with an empty body", async () => {
    await git.push("s1")
    expect(fetchMock).toHaveBeenCalledWith(
      "/api/v1/sessions/s1/git/push",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({}),
      }),
    )
  })

  it("pull POSTs the nested path with an empty body", async () => {
    await git.pull("s1")
    expect(fetchMock).toHaveBeenCalledWith(
      "/api/v1/sessions/s1/git/pull",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({}),
      }),
    )
  })

  it("commit POSTs the nested path with only the typed message", async () => {
    await git.commit("s1", "msg")
    expect(fetchMock).toHaveBeenCalledWith(
      "/api/v1/sessions/s1/git/commit",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ message: "msg" }),
      }),
    )
  })

  it("encodes the session id into the path", async () => {
    await git.stage("a/b c", "x.txt")
    expect(fetchMock).toHaveBeenCalledWith(
      "/api/v1/sessions/a%2Fb%20c/git/stage",
      expect.objectContaining({ method: "POST" }),
    )
  })
})

describe("file REST client targets /api/v1/sessions/:id/files/*", () => {
  it("read POSTs the nested path with a body-less session id", async () => {
    await fileApi.read(agentRoot("s1"), "a.txt")
    expect(fetchMock).toHaveBeenCalledWith(
      "/api/v1/sessions/s1/files/read",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ path: "a.txt" }),
      }),
    )
  })

  it("list POSTs the nested path with an empty body", async () => {
    await fileApi.list(agentRoot("s1"))
    expect(fetchMock).toHaveBeenCalledWith(
      "/api/v1/sessions/s1/files/list",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({}),
      }),
    )
  })

  it("write POSTs the nested path with path + content only", async () => {
    await fileApi.write(agentRoot("s1"), "a.txt", "hello")
    expect(fetchMock).toHaveBeenCalledWith(
      "/api/v1/sessions/s1/files/write",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ path: "a.txt", content: "hello" }),
      }),
    )
  })

  // rawUrl is a pure URL builder (no fetch): the image preview pane hands it
  // straight to an <img src>. It must hit the same GET /files/raw route the
  // markdown preview's asset proxy uses, with both segments encoded.
  it("rawUrl builds the GET /files/raw URL with encoded session id and path", () => {
    expect(fileApi.rawUrl(agentRoot("s1"), "img/logo.png")).toBe(
      "/api/v1/sessions/s1/files/raw?path=img%2Flogo.png",
    )
    expect(fileApi.rawUrl(agentRoot("a/b c"), "sp ace/ñ.png")).toBe(
      "/api/v1/sessions/a%2Fb%20c/files/raw?path=sp%20ace%2F%C3%B1.png",
    )
    expect(fetchMock).not.toHaveBeenCalled()
  })
})

// The save's freshness guard. The token is opt-in on the wire, and a refusal
// comes back as a typed error rather than as a status code the caller has to
// re-parse: the editor routes a conflict to a choice dialog, and everything
// else to the plain error toast.
describe("the guarded save", () => {
  it("omits the token entirely when the caller has none", async () => {
    await fileApi.write(agentRoot("s1"), "a.txt", "hello")
    expect(fetchMock).toHaveBeenCalledWith(
      "/api/v1/sessions/s1/files/write",
      expect.objectContaining({
        body: JSON.stringify({ path: "a.txt", content: "hello" }),
      }),
    )
  })

  it("sends both halves of the token when it has both", async () => {
    await fileApi.write(agentRoot("s1"), "a.txt", "hello", {
      modified: "2026-01-01T00:00:00+00:00",
      size: 5,
    })
    expect(fetchMock).toHaveBeenCalledWith(
      "/api/v1/sessions/s1/files/write",
      expect.objectContaining({
        body: JSON.stringify({
          path: "a.txt",
          content: "hello",
          expected_modified: "2026-01-01T00:00:00+00:00",
          expected_size: 5,
        }),
      }),
    )
  })

  it("sends no token at all when only one half is known", async () => {
    await fileApi.write(agentRoot("s1"), "a.txt", "hello", { modified: null, size: 5 })
    expect(fetchMock).toHaveBeenCalledWith(
      "/api/v1/sessions/s1/files/write",
      expect.objectContaining({
        body: JSON.stringify({ path: "a.txt", content: "hello" }),
      }),
    )
  })

  it("turns a 409 changed/file answer into a FileConflictError carrying the current stamp", async () => {
    fetchMock.mockResolvedValueOnce(
      new Response(
        JSON.stringify({
          error: "changed",
          message: "a.txt changed on disk after you opened it; nothing was written.",
          conflict: {
            modified: "2026-02-02T00:00:00+00:00",
            size: 42,
            deleted: false,
          },
        }),
        {
          status: 409,
          headers: {
            "content-type": "application/json",
            "x-dux-reason": "changed",
            "x-dux-subject": "file",
          },
        },
      ),
    )
    const err = await fileApi
      .write(agentRoot("s1"), "a.txt", "hello", { modified: "old", size: 5 })
      .catch((e: unknown) => e)
    expect(err).toBeInstanceOf(FileConflictError)
    const conflict = err as FileConflictError
    expect(conflict.status).toBe(409)
    expect(conflict.modified).toBe("2026-02-02T00:00:00+00:00")
    expect(conflict.size).toBe(42)
    expect(conflict.deleted).toBe(false)
  })

  it("reports a deleted-underneath refusal as its own rung", async () => {
    fetchMock.mockResolvedValueOnce(
      new Response(
        JSON.stringify({
          error: "changed",
          message: "a.txt was deleted on disk after you opened it; nothing was written.",
          conflict: { modified: null, size: null, deleted: true },
        }),
        {
          status: 409,
          headers: {
            "content-type": "application/json",
            "x-dux-reason": "changed",
            "x-dux-subject": "file",
          },
        },
      ),
    )
    const err = (await fileApi
      .write(agentRoot("s1"), "a.txt", "hello", { modified: "old", size: 5 })
      .catch((e: unknown) => e)) as FileConflictError
    expect(err.deleted).toBe(true)
    expect(String(err.message)).toContain("deleted")
  })

  it("reads a conflict from the reason the answer names and the stamp it carries", async () => {
    fetchMock.mockResolvedValueOnce(
      new Response(
        JSON.stringify({
          error: "changed",
          message: "The file changed on disk.",
          conflict: { modified: "2026-02-02T00:00:00+00:00", size: 7, deleted: false },
        }),
        { status: 409, headers: { "x-dux-reason": "changed", "x-dux-subject": "file" } },
      ),
    )
    const err = await fileApi
      .write(agentRoot("s1"), "a.txt", "hello", { modified: "old", size: 5 })
      .catch((e: unknown) => e)
    expect(err).toBeInstanceOf(FileConflictError)
    expect(err).toMatchObject({ status: 409, size: 7, deleted: false })
  })

  it("reads an unmappable character from the reason the answer names", async () => {
    fetchMock.mockResolvedValueOnce(
      new Response(
        JSON.stringify({
          error: "unmappable",
          message: "€ cannot be written in latin1.",
          character: "€",
          line: 2,
          column: 3,
          encoding: "latin1",
        }),
        { status: 422, headers: { "x-dux-reason": "unmappable" } },
      ),
    )
    const err = await fileApi
      .write(agentRoot("s1"), "a.txt", "€")
      .catch((e: unknown) => e)
    expect(err).toBeInstanceOf(FileUnmappableError)
    expect(err).toMatchObject({ character: "€", line: 2, column: 3, encoding: "latin1" })
  })

  it("falls back to a plain error when a 409 body cannot be read", async () => {
    fetchMock.mockResolvedValueOnce({
      ok: false,
      status: 409,
      clone: () => ({
        json: async () => {
          throw new Error("not json")
        },
      }),
      json: async () => ({}),
      text: async () => "something went wrong",
      headers: { get: () => null },
    } as unknown as Response)
    const err = (await fileApi
      .write(agentRoot("s1"), "a.txt", "hello", { modified: "old", size: 5 })
      .catch((e: unknown) => e)) as FileApiError
    expect(err).not.toBeInstanceOf(FileConflictError)
    expect(err.status).toBe(409)
    expect(err.message).toBe("something went wrong")
  })
})

// The batch routes exist so a multi-file stage is ONE request, one git call and
// one refresh. A client that looped the single-path route would broadcast N
// times and churn the pane.
describe("the batch stage and unstage clients", () => {
  function batchResponse(done: string[], refused: string[]) {
    fetchMock.mockResolvedValueOnce({
      ok: true,
      status: 200,
      json: async () => ({ done, refused }),
      text: async () => "",
      headers: { get: () => null },
    } as unknown as Response)
  }

  it("stageMany POSTs every path once to the batch route", async () => {
    batchResponse(["a.txt", "b.txt"], [])
    await git.stageMany("s1", ["a.txt", "b.txt"])
    expect(fetchMock).toHaveBeenCalledTimes(1)
    expect(fetchMock).toHaveBeenCalledWith(
      "/api/v1/sessions/s1/git/stage-files",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ paths: ["a.txt", "b.txt"] }),
      }),
    )
  })

  it("unstageMany POSTs to its own route", async () => {
    batchResponse(["a.txt"], [])
    await git.unstageMany("s1", ["a.txt"])
    expect(fetchMock).toHaveBeenCalledWith(
      "/api/v1/sessions/s1/git/unstage-files",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ paths: ["a.txt"] }),
      }),
    )
  })

  it("hands back the server's partition so the caller can say what was skipped", async () => {
    batchResponse(["a.txt"], ["gone.txt"])
    const result = await git.stageMany("s1", ["a.txt", "gone.txt"])
    expect(result).toEqual({ done: ["a.txt"], refused: ["gone.txt"] })
  })

  it("reads a 422 refused partial batch with x-dux-done: paths as a BatchResult carrying dux's chips instead of throwing", async () => {
    const partialProse = [
      "Staged 1 file, but could not stage ",
      chip("only"),
      ". Refresh the changes to see what remains.",
    ]
    fetchMock.mockResolvedValueOnce(
      new Response(
        JSON.stringify({
          error: "refused",
          message: "Staged 1 file, but could not stage only. Refresh the changes to see what remains.",
          segments: partialProse,
          done: ["a.txt"],
          refused: ["only"],
          reasons: { only: "There is nothing in only/ to stage." },
          left_out_repositories: 0,
          left_out_worktrees: 0,
        }),
        {
          status: 422,
          headers: {
            "content-type": "application/json",
            "x-dux-reason": "refused",
            "x-dux-done": "paths",
          },
        },
      ),
    )
    const result = await git.stageMany("s1", ["a.txt", "only"])
    expect(result).toEqual({
      done: ["a.txt"],
      refused: ["only"],
      reasons: { only: "There is nothing in only/ to stage." },
      said: partialProse,
      left_out_repositories: 0,
      left_out_worktrees: 0,
    })
  })

  it("rejects with structured ReplyError fields on 409 changed/paths, 422 refused (all refused), and 413 too-large", async () => {
    const stale = [
      "None of the 2 selected files are in this worktree's unstaged changes any more, starting with ",
      chip("a.txt"),
      ". Refresh the changes and try again.",
    ]
    fetchMock.mockResolvedValueOnce(
      duxAnswer(409, { "x-dux-reason": "changed", "x-dux-subject": "paths" }, stale),
    )
    const staleErr = await git.stageMany("s1", ["a.txt", "b.txt"]).catch((e: unknown) => e)
    expect(staleErr).toBeInstanceOf(GitRequestError)
    expect(staleErr).toMatchObject({
      kind: "try-again",
      reason: "changed",
      subject: "paths",
      said: stale,
    })

    const refused = ["There is nothing in ", chip("only/"), " to stage."]
    fetchMock.mockResolvedValueOnce(duxAnswer(422, { "x-dux-reason": "refused" }, refused))
    const refusedErr = await git.stageMany("s1", ["only"]).catch((e: unknown) => e)
    expect(refusedErr).toBeInstanceOf(GitRequestError)
    expect(refusedErr).toMatchObject({
      kind: "wrong",
      reason: "refused",
      said: refused,
    })

    const tooLarge = [
      "2001 files were named, which is more than the 2000 one request may carry. Select fewer files, or filter the list and act on it in batches.",
    ]
    fetchMock.mockResolvedValueOnce(
      duxAnswer(413, { "x-dux-reason": "too-large", "x-dux-field": "paths" }, tooLarge),
    )
    const tooLargeErr = await git.stageMany("s1", ["a.txt"]).catch((e: unknown) => e)
    expect(tooLargeErr).toBeInstanceOf(GitRequestError)
    expect(tooLargeErr).toMatchObject({
      kind: "wrong",
      reason: "too-large",
      field: "paths",
      said: tooLarge,
    })
  })
})

// Discard has no batch route: each file is independent and a refusal on one
// ("unstage it first") must not block the rest.
describe("discardMany", () => {
  it("runs the single-path route once per file and never in parallel", async () => {
    const releases: Array<() => void> = []
    fetchMock.mockImplementation(
      () =>
        new Promise((resolve) => {
          releases.push(() =>
            resolve({
              ok: true,
              status: 200,
              json: async () => ({}),
              text: async () => "",
              headers: { get: () => null },
            } as unknown as Response),
          )
        }),
    )

    const pending = git.discardMany("s1", ["a.txt", "b.txt"], {})
    // Parallel checkouts contend on index.lock, so the second request must not
    // exist until the first has answered.
    await Promise.resolve()
    expect(fetchMock).toHaveBeenCalledTimes(1)
    releases[0]()
    // The first answer's body is read before the second request goes.
    await vi.waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(2))
    releases[1]()
    const result = await pending

    expect(result.done).toEqual(["a.txt", "b.txt"])
    expect(result.failed).toEqual([])
    expect(fetchMock).toHaveBeenNthCalledWith(
      1,
      "/api/v1/sessions/s1/git/discard",
      // A row with no kind of its own is confirmed as a file.
      expect.objectContaining({ body: JSON.stringify({ path: "a.txt", kind: "file" }) }),
    )
  })

  it("carries each refusal back to the caller instead of failing the rest", async () => {
    fetchMock.mockResolvedValueOnce({
      ok: false,
      status: 400,
      json: async () => ({}),
      text: async () => "Unstage the file first.",
      headers: { get: () => null },
    } as unknown as Response)
    fetchMock.mockResolvedValueOnce({
      ok: true,
      status: 200,
      json: async () => ({}),
      text: async () => "",
      headers: { get: () => null },
    } as unknown as Response)

    const result = await git.discardMany("s1", ["locked.txt", "ok.txt"], {})
    expect(result.done).toEqual(["ok.txt"])
    expect(result.failed).toEqual([
      expect.objectContaining({
        path: "locked.txt",
        message: "Unstage the file first.",
        error: expect.any(GitRequestError),
      }),
    ])
  })

  // Another device drives the agent: every path left would get the same
  // answer, so the batch ends there and says how many it never sent.
  it("stops at the refusal that says another device drives the agent", async () => {
    fetchMock.mockResolvedValueOnce({
      ok: true,
      status: 200,
      json: async () => ({}),
      text: async () => "",
      headers: { get: () => null },
    } as unknown as Response)
    fetchMock.mockResolvedValueOnce({
      ok: false,
      status: 423,
      json: async () => ({}),
      text: async () => "This agent is being driven from Firefox on Linux right now.",
      headers: { get: () => null },
    } as unknown as Response)

    const result = await git.discardMany("s1", ["a.txt", "b.txt", "c.txt"], {})
    expect(fetchMock).toHaveBeenCalledTimes(2)
    expect(result.done).toEqual(["a.txt"])
    expect(result.failed).toEqual([])
    expect(result.stopped).toEqual(
      expect.objectContaining({
        message: "This agent is being driven from Firefox on Linux right now.",
        unsent: 2,
        error: expect.any(GitRequestError),
      }),
    )
  })

  it("carries the ReplyError and structured prose with chips on driven and other refusals", async () => {
    const driven: import("./prose").Prose = [
      "Cannot delete this folder because ",
      chip("Firefox on Linux"),
      " is driving the agent.",
    ]
    fetchMock.mockResolvedValueOnce(duxAnswer(423, { "x-dux-reason": "driven" }, driven))
    const stoppedResult = await git.discardMany("s1", ["a.txt", "b.txt"], {})
    expect(stoppedResult.done).toEqual([])
    expect(stoppedResult.stopped).toEqual(
      expect.objectContaining({
        message: "Cannot delete this folder because Firefox on Linux is driving the agent.",
        said: driven,
        unsent: 2,
      }),
    )
    expect(stoppedResult.stopped?.error).toBeInstanceOf(GitRequestError)

    const locked: import("./prose").Prose = [
      "Could not discard ",
      chip("a.txt"),
      ". Git's lock ",
      chip(".git/index.lock"),
      " is held by another git process.",
    ]
    fetchMock.mockResolvedValueOnce(
      duxAnswer(409, { "x-dux-reason": "in-the-way", "retry-after": "2" }, locked),
    )
    const refused: import("./prose").Prose = ["Unstage ", chip("b.txt"), " before discarding it."]
    fetchMock.mockResolvedValueOnce(duxAnswer(422, { "x-dux-reason": "refused" }, refused))
    const failedResult = await git.discardMany("s1", ["a.txt", "b.txt"], {})
    expect(failedResult.done).toEqual([])
    expect(failedResult.failed).toEqual([
      expect.objectContaining({
        path: "a.txt",
        message: "Could not discard a.txt. Git's lock .git/index.lock is held by another git process.",
        said: locked,
        error: expect.objectContaining({ reason: "in-the-way", retryAfter: 2 }),
      }),
      expect.objectContaining({
        path: "b.txt",
        message: "Unstage b.txt before discarding it.",
        said: refused,
        error: expect.objectContaining({ reason: "refused" }),
      }),
    ])
  })
})

describe("a git request the network dropped", () => {
  it.each([
    ["stage", () => git.stage("s1", "a.txt")],
    ["commit", () => git.commit("s1", "msg")],
  ] as const)("%s says so in a full sentence, not the network's own words", async (_, request) => {
    fetchMock.mockRejectedValueOnce(new TypeError("Failed to fetch"))
    const error = await request().catch((e: unknown) => e)
    expect(error).toMatchObject({
      status: 0,
      unsure: true,
      message:
        "The connection to dux dropped before it answered, so it is not known whether the change was made. Look at the changes before trying again.",
    })
  })
})

describe("the git client's deadlines", () => {
  function hangUntilAborted() {
    fetchMock.mockImplementationOnce(
      (_path: string, init: RequestInit) =>
        new Promise<Response>((_resolve, reject) => {
          init.signal?.addEventListener("abort", () => {
            reject(new DOMException("aborted", "AbortError"))
          })
        }),
    )
  }

  it("waits for a stage as long as the server takes", async () => {
    vi.useFakeTimers()
    try {
      hangUntilAborted()
      let settled = false
      void git.stage("s1", "a.txt").then(
        () => {
          settled = true
        },
        () => {
          settled = true
        },
      )
      await vi.advanceTimersByTimeAsync(600_000)
      expect(settled).toBe(false)
    } finally {
      vi.useRealTimers()
    }
  })

  it("waits for a commit as long as its hooks take", async () => {
    vi.useFakeTimers()
    try {
      hangUntilAborted()
      let settled = false
      void git.commit("s1", "msg").finally(() => {
        settled = true
      })
      await vi.advanceTimersByTimeAsync(600_000)
      expect(settled).toBe(false)
    } finally {
      vi.useRealTimers()
    }
  })
})
