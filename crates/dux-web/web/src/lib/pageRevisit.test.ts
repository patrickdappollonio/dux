import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

import { registerPageRevisit } from "./pageRevisit"

let windowListeners = new Map<string, Set<() => void>>()
let documentListeners = new Map<string, Set<() => void>>()
let visibilityState: "visible" | "hidden" = "visible"

function emitWindow(type: string): void {
  for (const fn of [...(windowListeners.get(type) ?? [])]) fn()
}

function emitDocument(type: string): void {
  for (const fn of [...(documentListeners.get(type) ?? [])]) fn()
}

beforeEach(() => {
  windowListeners = new Map()
  documentListeners = new Map()
  visibilityState = "visible"
  vi.stubGlobal("window", {
    addEventListener: (type: string, fn: () => void) => {
      const set = windowListeners.get(type) ?? new Set()
      set.add(fn)
      windowListeners.set(type, set)
    },
    removeEventListener: (type: string, fn: () => void) => {
      windowListeners.get(type)?.delete(fn)
    },
  })
  vi.stubGlobal("document", {
    get visibilityState() {
      return visibilityState
    },
    addEventListener: (type: string, fn: () => void) => {
      const set = documentListeners.get(type) ?? new Set()
      set.add(fn)
      documentListeners.set(type, set)
    },
    removeEventListener: (type: string, fn: () => void) => {
      documentListeners.get(type)?.delete(fn)
    },
  })
})

afterEach(() => {
  vi.unstubAllGlobals()
})

describe("registerPageRevisit", () => {
  it("fires when the page becomes visible or the window regains focus", () => {
    const onRevisit = vi.fn()
    const stop = registerPageRevisit(onRevisit)

    visibilityState = "hidden"
    emitDocument("visibilitychange")
    expect(onRevisit).not.toHaveBeenCalled()

    // A focus event arriving while the document is still hidden is ignored.
    emitWindow("focus")
    expect(onRevisit).not.toHaveBeenCalled()

    visibilityState = "visible"
    emitDocument("visibilitychange")
    expect(onRevisit).toHaveBeenCalledTimes(1)

    emitWindow("focus")
    expect(onRevisit).toHaveBeenCalledTimes(2)

    stop()
    emitDocument("visibilitychange")
    emitWindow("focus")
    expect(onRevisit).toHaveBeenCalledTimes(2)
  })
})
