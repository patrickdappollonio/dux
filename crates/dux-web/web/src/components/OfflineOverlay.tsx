import { RefreshCw } from "lucide-react"
import { useEffect, useState } from "react"
import { createPortal } from "react-dom"

import { Spinner } from "@/components/Spinner"
import { Button } from "@/components/ui/button"
import type { ReconnectPlanEvent } from "@/lib/reconnectingSocket"
import { reconnect, useDux } from "@/lib/store"

// Shared with `public/offline.html` so the modal matches the service-worker
// page; left-aligned in an inline-block so lines do not center independently.
const DUX_ART = `       ░██
       ░██
 ░████████ ░██    ░██ ░██    ░██
░██    ░██ ░██    ░██  ░██  ░██
░██    ░██ ░██    ░██   ░█████
░██   ░███ ░██   ░███  ░██  ░██
 ░█████░██  ░█████░██ ░██    ░██ `

const COUNTDOWN_SAMPLE_MS = 1000

// Ceiling so the last visible second reads "1 s" rather than a lingering "0 s".
function secondsUntil(at: number, now: number): number {
  return Math.max(0, Math.ceil((at - now) / 1000))
}

function secs(ms: number): string {
  return `${Math.round(ms / 1000)} s`
}

function attemptsWord(n: number): string {
  return n === 1 ? "1 attempt" : `${n} attempts`
}

// Caller keys on `at` so each attempt remounts and samples the clock fresh;
// aria-hidden keeps per-second ticks out of the polite live region below.
function CountdownLine({ prefix, at }: { prefix: string; at: number }) {
  const [now, setNow] = useState(() => Date.now())
  useEffect(() => {
    const id = setInterval(() => setNow(Date.now()), COUNTDOWN_SAMPLE_MS)
    return () => clearInterval(id)
  }, [])
  return <p aria-hidden>{`${prefix} Retrying in ${secondsUntil(at, now)} s.`}</p>
}

// Derived display copy for the current reconnect phase; `counter.at` is the next-attempt timestamp.
type OverlayFace = {
  title: string
  spinner: boolean
  counter: { text: string; at: number | null } | null
  stable: string
  button: string
}

function copyFor(plan: ReconnectPlanEvent | null): OverlayFace {
  if (plan?.phase === "given_up") {
    return {
      title: "Not connected to dux",
      spinner: false,
      counter: null,
      stable: `dux stopped trying after ${attemptsWord(plan.attempt)}. Reconnect when the server is back, or check that this device is online.`,
      button: "Reconnect",
    }
  }
  const title = "Reconnecting to dux…"
  const button = "Reconnect now"
  if (plan?.phase === "connecting") {
    return {
      title,
      spinner: true,
      counter: {
        text:
          plan.budget > 0
            ? `Attempt ${plan.attempt} of ${plan.budget}, connecting…`
            : `Attempt ${plan.attempt}, connecting…`,
        at: null,
      },
      stable: `If the server is unreachable this can take up to ${secs(plan.attemptTimeoutMs)}.`,
      button,
    }
  }
  // Before the first reconnect plan arrives, omit the attempt counter rather than guessing.
  const countable = plan !== null && plan.attempt >= 1 && plan.nextAttemptAt !== null
  return {
    title,
    spinner: true,
    counter: countable
      ? {
          text:
            plan.budget > 0
              ? `Attempt ${plan.attempt} of ${plan.budget} failed.`
              : `Attempt ${plan.attempt} failed.`,
          at: plan.nextAttemptAt,
        }
      : null,
    stable: "The server may be down or this device may be offline.",
    button,
  }
}

// Full-screen reconnect modal; stays mounted on the sticky `offline` flag so
// brief connecting blips between retries do not flicker.
export function OfflineOverlay() {
  const { offline, reconnectPlan } = useDux()
  if (!offline) return null
  const face = copyFor(reconnectPlan)

  return createPortal(
    <div
      role="alertdialog"
      aria-modal="true"
      aria-labelledby="offline-overlay-title"
      aria-describedby="offline-overlay-desc"
      className="fixed inset-0 z-[100] flex items-center justify-center bg-background/40 p-6 backdrop-grayscale supports-backdrop-filter:backdrop-blur-sm"
    >
      <div className="w-full max-w-md rounded-xl border bg-card p-6 text-center text-card-foreground shadow-xl">
        <pre
          aria-hidden
          className="mx-auto mb-6 inline-block text-left font-blocks text-[11px] leading-[1.15] text-muted-foreground"
        >
          {DUX_ART}
        </pre>
        <h1
          id="offline-overlay-title"
          className="mb-1.5 flex items-center justify-center gap-2 text-lg font-semibold"
        >
          {face.spinner ? (
            <Spinner kind="ring" size="md" tone="muted" />
          ) : null}
          {face.title}
        </h1>
        <div className="mb-6 space-y-1 text-sm leading-relaxed text-muted-foreground">
          {face.counter !== null && face.counter.at !== null ? (
            <CountdownLine
              key={face.counter.at}
              prefix={face.counter.text}
              at={face.counter.at}
            />
          ) : null}
          {/* Live region announces attempt changes once per attempt; ticking
              counters render visually above and repeat here without seconds. */}
          <div id="offline-overlay-desc" aria-live="polite" className="space-y-1">
            {face.counter === null ? null : face.counter.at === null ? (
              <p>{face.counter.text}</p>
            ) : (
              <p className="sr-only">{face.counter.text}</p>
            )}
            <p>{face.stable}</p>
          </div>
        </div>
        <Button onClick={reconnect} className="max-md:min-h-10 pointer-coarse:min-h-10">
          <RefreshCw aria-hidden />
          {face.button}
        </Button>
      </div>
    </div>,
    document.body,
  )
}
