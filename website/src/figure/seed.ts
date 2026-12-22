import { seedStaticSnapshot } from "@/lib/store"

import { bootstrap, spineAt, STILL_MOMENT, type Moment } from "./workspace"

// Puts the workspace at `moment` into the REAL store, so the components read it through the
// real `useDux()`; runs at build time, before each `renderToStaticMarkup`, never in a browser.
export function seedFigureWorkspace(moment: Moment = STILL_MOMENT): void {
  seedStaticSnapshot({
    booted: true,
    conn: "open",
    spine: spineAt(moment),
    bootstrap,
    selectedTarget: { kind: "agent", sessionId: moment.focused, tabId: moment.focused },
    selectedSessionId: moment.focused,
    changes: {
      sessionId: moment.focused,
      phase: "loaded",
      rev: 1,
      staged: [],
      unstaged: moment.files,
      error: null,
    },
  })
}
