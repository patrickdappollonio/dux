// Same-origin `window.opener` handshake so a standalone editor tab can act under
// its opener's page seat without passing ids through the URL, history, or storage.

import { useEffect, useSyncExternalStore } from "react"

import { fileApi } from "@/lib/fileApi"
import { rootKey, type EditorRoot } from "@/lib/editorRoot"
import { actingPageIds, actsForOpener, adoptOpenerPages } from "@/lib/pageSeat"

/** Required on `_blank` links to the standalone editor: `_blank` drops `window.opener` without `rel="opener"`. */
export const EDITOR_TAB_REL = "opener"

const ASK = "dux:pages?"
const TELL = "dux:pages"

const ANSWER_WAIT_MS = 1500

function messageType(data: unknown): unknown {
  return typeof data === "object" && data !== null ? (data as { type?: unknown }).type : undefined
}

export function answerOpenedTabs(): () => void {
  const onMessage = (event: MessageEvent) => {
    if (event.origin !== window.location.origin || messageType(event.data) !== ASK) return
    const asking = event.source as Window | null
    if (asking === null) return
    let openedHere = false
    try {
      openedHere = asking.opener === window
    } catch {
      // A window that has left this origin: not ours to answer.
    }
    if (!openedHere) return
    asking.postMessage({ type: TELL, pages: actingPageIds() }, window.location.origin)
  }
  window.addEventListener("message", onMessage)
  return () => window.removeEventListener("message", onMessage)
}

function opener(): Window | null {
  const from = window.opener as Window | null | undefined
  return from != null && !from.closed ? from : null
}

export function hasOpener(): boolean {
  return typeof window !== "undefined" && opener() !== null
}

/** Resolves true only when the opener returned a different set of page ids than already held. */
export function askOpenerForPages(): Promise<boolean> {
  const from = hasOpener() ? opener() : null
  if (from === null) return Promise.resolve(false)
  return new Promise((resolve) => {
    const finish = (changed: boolean) => {
      window.removeEventListener("message", onMessage)
      window.clearTimeout(timer)
      resolve(changed)
    }
    const onMessage = (event: MessageEvent) => {
      if (event.origin !== window.location.origin || event.source !== from) return
      if (messageType(event.data) !== TELL) return
      const pages = (event.data as { pages?: unknown }).pages
      finish(Array.isArray(pages) && adoptOpenerPages(pages))
    }
    const timer = window.setTimeout(() => finish(false), ANSWER_WAIT_MS)
    window.addEventListener("message", onMessage)
    from.postMessage({ type: ASK }, window.location.origin)
  })
}

export type OpenerVerdict = "asking" | "allowed" | "refused"

type Asked = { owner: string; verdict: OpenerVerdict }

// An immutable snapshot replaced on every change, as `useSyncExternalStore` needs.
let verdicts: Readonly<Record<string, Asked>> = {}
const listeners = new Set<() => void>()

function setVerdict(key: string, asked: Asked): void {
  verdicts = { ...verdicts, [key]: asked }
  for (const listener of listeners) listener()
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener)
  return () => listeners.delete(listener)
}

const snapshot = () => verdicts

async function askServer(root: EditorRoot, owner: string): Promise<void> {
  const key = rootKey(root)
  setVerdict(key, { owner, verdict: "asking" })
  if (!actsForOpener()) await askOpenerForPages()
  let allowed = actsForOpener() && (await fileApi.writable(root))
  // An opener that reloaded is a new page: ask it again before believing a refusal.
  if (!allowed && (await askOpenerForPages())) allowed = await fileApi.writable(root)
  if (verdicts[key]?.owner !== owner) return
  setVerdict(key, { owner, verdict: allowed ? "allowed" : "refused" })
}

/** Server verdict on whether this tab may write under `root` while `owner` drives;
 * returns `null` when `owner` is null or this tab has no opener. */
export function useOpenerVerdict(root: EditorRoot, owner: string | null): OpenerVerdict | null {
  const key = rootKey(root)
  const asked = useSyncExternalStore(subscribe, snapshot, snapshot)[key]
  const ask = owner !== null && hasOpener()
  const current = asked !== undefined && asked.owner === owner
  useEffect(() => {
    if (ask && owner !== null && verdicts[key]?.owner !== owner) void askServer(root, owner)
  }, [ask, key, owner, root])
  if (!ask) return null
  return current ? asked.verdict : "asking"
}

/// Forget every answer, for tests.
export function resetOpenerVerdicts(): void {
  verdicts = {}
}
