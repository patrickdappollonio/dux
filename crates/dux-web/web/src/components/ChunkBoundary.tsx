import { Component, type ErrorInfo, type ReactNode } from "react"

import { Button } from "@/components/ui/button"
import { CopyDetails } from "@/components/CopyDetails"
import { confirmedSameDux } from "@/lib/authGate"
import { messageOf, type Caught } from "@/lib/errorText"

// Embedded asset hashes change across server rebuilds; chunk 404s auto-reload
// once per window, only after confirming the address still serves this dux.
const RELOAD_KEY = "dux-chunk-reload"
const RELOAD_WINDOW_MS = 30_000

function tryClaimReload(): boolean {
  try {
    const last = Number(sessionStorage.getItem(RELOAD_KEY) ?? 0)
    if (Date.now() - last < RELOAD_WINDOW_MS) return false
    sessionStorage.setItem(RELOAD_KEY, String(Date.now()))
    return true
  } catch {
    // Treat unavailable sessionStorage as already reloaded to avoid reload loops.
    return false
  }
}

// Dynamic-import error strings across browsers and Vite CSS preload failures.
const CHUNK_LOAD_FAILURE =
  /Failed to fetch dynamically imported module|error loading dynamically imported module|Importing a module script failed|Unable to preload CSS/i

const AREAS = {
  pane: {
    title: "This pane hit an error",
    body: "This pane stopped drawing after an error. Your agents and terminals keep running on the server, and reloading the page brings the pane back.",
  },
  editor: {
    title: "This part of the editor hit an error",
    body: "This part of the editor stopped drawing after an error. Reloading the page brings it back.",
  },
  dialog: {
    title: "This dialog hit an error",
    body: "This dialog stopped drawing after an error. Reloading the page brings it back.",
  },
} as const

function isChunkLoadFailure(error: unknown): boolean {
  return CHUNK_LOAD_FAILURE.test(messageOf(error))
}

type State = { caught: Caught | null }

type Props = {
  children: ReactNode
  area: keyof typeof AREAS
  // Clears a caught error and retries children when changed; pass an identity
  // that changes only when navigating to a different target.
  resetKey?: string
}

export class ChunkBoundary extends Component<Props, State> {
  state: State = { caught: null }

  static getDerivedStateFromError(error: unknown): State {
    return { caught: { error, componentStack: "" } }
  }

  componentDidUpdate(prev: Props) {
    if (this.state.caught !== null && prev.resetKey !== this.props.resetKey) {
      this.setState({ caught: null })
    }
  }

  componentDidCatch(error: unknown, info: ErrorInfo) {
    this.setState({ caught: { error, componentStack: info.componentStack ?? "" } })
    if (!isChunkLoadFailure(error)) return
    void confirmedSameDux().then((same) => {
      if (same && tryClaimReload()) location.reload()
    })
  }

  render() {
    const { caught } = this.state
    if (caught === null) return this.props.children
    const chunk = isChunkLoadFailure(caught.error)
    return (
      <div className="flex h-full w-full flex-col items-center justify-center gap-4 p-6 text-center">
        <div className="max-w-sm rounded-lg border bg-card p-6 text-card-foreground shadow-sm">
          <p className="text-sm font-medium">
            {chunk ? "dux needs a reload" : AREAS[this.props.area].title}
          </p>
          {chunk ? (
            <p className="mt-2 text-sm text-muted-foreground">
              The dux server likely restarted with a new build, so this tab is out
              of date. Reload to pick up the latest version.
            </p>
          ) : (
            <>
              <p className="mt-2 text-sm text-muted-foreground">
                {AREAS[this.props.area].body} If it happens again, copy the details
                below into your report.
              </p>
              <pre className="mt-3 max-h-40 overflow-auto rounded-md border bg-muted p-2 text-left font-mono text-xs whitespace-pre-wrap break-words text-foreground">
                {messageOf(caught.error)}
              </pre>
            </>
          )}
          <div className="mt-4 flex flex-wrap items-center justify-center gap-2">
            <Button className="max-md:min-h-10 pointer-coarse:min-h-10" onClick={() => location.reload()}>
              Reload
            </Button>
            {chunk ? null : <CopyDetails caught={caught} />}
          </div>
        </div>
      </div>
    )
  }
}
