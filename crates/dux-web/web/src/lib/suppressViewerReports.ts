import type { Terminal } from "@xterm/xterm"

// dux-core's `alacritty_terminal` already answers PTY queries; returning `true`
// from custom parser handlers stops xterm from emitting duplicate replies via `onData`.

// Matches xterm's OSC color handler: replies for any "?" slot, letting pure
// SET payloads fall through so the viewer still recolors.
export function isColorQuery(data: string): boolean {
  return data.split(";").includes("?")
}

export function suppressViewerReports(term: Terminal): void {
  const swallow = () => true

  // Primary and Secondary Device Attributes; xterm has no Tertiary (CSI = c) responder.
  term.parser.registerCsiHandler({ final: "c" }, swallow)
  term.parser.registerCsiHandler({ prefix: ">", final: "c" }, swallow)

  // Device Status Report. xterm replies only to CSI 5 n and CSI 6 n, so any
  // other `CSI Ps n` falls through; the DEC private form is all reports.
  term.parser.registerCsiHandler(
    { final: "n" },
    (params) => params[0] === 5 || params[0] === 6,
  )
  term.parser.registerCsiHandler({ prefix: "?", final: "n" }, swallow)

  // DECRQM mode reports (CSI [?] Ps $ p).
  term.parser.registerCsiHandler({ intermediates: "$", final: "p" }, swallow)
  term.parser.registerCsiHandler(
    { prefix: "?", intermediates: "$", final: "p" },
    swallow,
  )

  // DECRQSS status-string reports: xterm answers DCS $ q ... ST. Pure reports.
  term.parser.registerDcsHandler({ intermediates: "$", final: "q" }, swallow)

  // OSC 4 (indexed palette) and 10/11/12 (fg/bg/cursor) color queries.
  term.parser.registerOscHandler(4, isColorQuery)
  term.parser.registerOscHandler(10, isColorQuery)
  term.parser.registerOscHandler(11, isColorQuery)
  term.parser.registerOscHandler(12, isColorQuery)
}

export const FOCUS_IN_REPORT = "\x1b[I"
export const FOCUS_OUT_REPORT = "\x1b[O"

// Matches xterm's volunteered focus reports on DECSET 1004 (which bypass parser
// handlers); callers drop these during replay while keeping real focus changes.
export function isFocusReport(data: string): boolean {
  return data === FOCUS_IN_REPORT || data === FOCUS_OUT_REPORT
}
