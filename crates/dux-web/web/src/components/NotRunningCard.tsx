import type { ReactNode } from "react"

import { StartAgentButton } from "@/components/StartAgentButton"
import { DOCS_AGENT_TABS_RESUME } from "@/lib/docs"
import { cn } from "@/lib/utils"

// Full-pane placeholder card for a stopped agent or dormant tab; the
// single-line stopped-agent band above the dock reuses RunOutput directly.

const ICON_SIZE = {
  large: "size-20",
  small: "size-10",
} as const

export function NotRunningCard({
  icon,
  title,
  subtitle,
  output,
  details,
  note,
  start,
  testId,
}: {
  /** The duck: large on a card with the pane to itself, small beside the
   * dock, none where the idle screen above already draws the logo. */
  icon: "large" | "small" | "none"
  /** Which part is not running, in one sentence. */
  title: ReactNode
  /** How the last run ended, when it ended badly. */
  subtitle?: ReactNode
  /** The last lines the run printed; no section when there are none. */
  output?: readonly string[]
  /** What starting it does. The resume docs link follows it. */
  details: ReactNode
  /** A quiet sentence about the provider, under the details. */
  note?: ReactNode
  /** The words on the button are the caller's: "Start" starts the agent,
   * "Start session" one of its tabs. Start loads until the promise `onStart`
   * returns settles. */
  start: {
    sessionId: string
    tabId: string
    onStart: () => Promise<unknown> | void
    label: string
  }
  testId?: string
}) {
  return (
    <div
      data-testid={testId}
      // py-6 keeps the focus ring inside the scroll container; my-auto below
      // centers without pushing an overflowing card above the top edge.
      className="flex h-full w-full select-none flex-col items-center overflow-x-hidden overflow-y-auto px-6 py-6 text-center"
    >
      <div className="my-auto flex w-full flex-col items-center gap-3">
        {icon === "none" ? null : (
          <img
            src="/dux-logo.png"
            alt=""
            aria-hidden
            className={cn("object-contain opacity-70", ICON_SIZE[icon])}
          />
        )}
        {/* Divs so block titles are valid; literal spaces keep textContent
            sentences separate without affecting layout. */}
        <div className="max-w-md space-y-2">
          <div className="text-sm font-medium">{title}</div>
          {subtitle ? (
            <>
              {" "}
              <div className="text-sm text-muted-foreground">{subtitle}</div>
            </>
          ) : null}
          {output && output.length > 0 ? (
            <>
              {" "}
              <div className="space-y-1 text-left">
                <p className="text-xs font-medium text-muted-foreground">Last output</p>
                <RunOutput lines={output} where="card" />
              </div>
            </>
          ) : null}{" "}
          <div
            data-slot="not-running-details"
            className="text-sm text-muted-foreground"
          >
            {details}{" "}
            <a
              href={DOCS_AGENT_TABS_RESUME}
              target="_blank"
              rel="noopener noreferrer"
              className="text-primary underline underline-offset-2"
            >
              How resume works&nbsp;&rarr;
            </a>
          </div>
          {note ? (
            <div data-slot="not-running-note" className="text-sm text-muted-foreground empty:hidden">
              {note}
            </div>
          ) : null}
        </div>
        {/* Matches the take-over card's touch height. */}
        <StartAgentButton
          sessionId={start.sessionId}
          tabId={start.tabId}
          onStart={start.onStart}
          place="card"
        >
          {start.label}
        </StartAgentButton>
      </div>
    </div>
  )
}

/** Last lines of run output; framed on a card, unframed inside a popover. */
export function RunOutput({
  lines,
  where,
}: {
  lines: readonly string[]
  where: "card" | "popover"
}) {
  return (
    <pre
      className={cn(
        "overflow-auto whitespace-pre-wrap break-words font-mono text-xs",
        where === "card"
          ? "max-h-40 rounded-md border border-border/60 bg-muted/40 px-2 py-1.5 text-left text-muted-foreground/80"
          : "max-h-60 text-muted-foreground",
      )}
    >
      {lines.join("\n")}
    </pre>
  )
}
