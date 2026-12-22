import type * as React from "react"

import tourData from "../data/tour.json"
import { frameAt, frameTimes, gridCss, rowHtml, screenAt, type Tour } from "../lib/tour"

// The agent's terminal in the web UI figures: the terminal UI recording's own centre pane,
// the output of the agent the recording has selected, so both surfaces on the page show
// one program's output. xterm.js cannot run in a build-time render, so the rows are the
// recording's, drawn as the site draws the recording; the faces are the app's own.

const tour = tourData as unknown as Tour

/** The centre pane's text: inside its border, from its first row to the line above its key hints. */
export const TERMINAL_CUT = { c0: 30, c1: 110, r0: 2, r1: 31 }

const APP_FACES = '"Dux Mono Symbols", "Dux Mono", "Dux Mono Fill", ui-monospace, monospace'
const SCOPE = ".figure-term"

/** The CSS for the terminal's grid, for the figures' pages, which hold no script. */
export const terminalCss = `${gridCss(tour, SCOPE, APP_FACES)}${SCOPE}{font-size:13px}`

/** The pane `at` milliseconds into the recording, with the cursor where it showed. */
export function TourTerminal({ at }: { at: number }) {
  const index = frameAt(frameTimes(tour), at)
  const screen = screenAt(tour, index)
  const cursor = tour.frames[index][2]
  const { c0, c1, r0, r1 } = TERMINAL_CUT
  const rows = screen.slice(r0, r1).map((runs, i) =>
    rowHtml(runs, cursor && cursor[1] === r0 + i ? cursor[0] : null),
  )
  return (
    <div className="h-full min-h-0 overflow-hidden bg-background px-4 py-3">
      <div
        className="figure-term"
        style={{ "--cols": c1 - c0, "--rows": r1 - r0, "--c0": c0 } as React.CSSProperties}
      >
        {rows.map((html, i) => (
          <div key={i} className="tr" dangerouslySetInnerHTML={{ __html: html }} />
        ))}
      </div>
    </div>
  )
}
