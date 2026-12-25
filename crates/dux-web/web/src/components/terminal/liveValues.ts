// One-way ref snapshot of render-computed settings for long-lived lifecycle closures;
// writable state belongs in channels.ts.
import { useLayoutEffect, useRef } from "react"

import type { AgentTabView } from "@/lib/types"
import type { ConfiguredDropPaste, DropPasteProfile } from "@/lib/fileDrop"

export type TerminalLiveSettings = {
  // agent_scrollback_lines, read on each connect so xterm's 1000-line default does not trim replay.
  scrollbackLines: number
  copyOnSelect: boolean
  // `ui.drag_selects_text`: a plain mouse drag selects while the program tracks the mouse.
  dragSelectsText: boolean
  // Raw ui.terminal_font_* values; callers resolve them through terminalFont.ts.
  fontFamily: string
  fontSize: number
  // Derived from [server] file_drop_max_bytes > 0; false before bootstrap loads.
  fileDropEnabled: boolean
  // Published [server] file_drop_max_bytes limit; 0 when switched off or before bootstrap.
  fileDropMaxBytes?: number
  /// `ui.upload_pasted_text_chars`, 0 when off or unpublished.
  pastedTextChars: number
  attentionGraceMs: number
  webNotifications: boolean
  hyperlinks: boolean
  // Resolved server-side against the passthrough master switch.
  clipboardPassthrough: "focused" | "always" | "off"
  notifyTitle: string
  providerName: string | undefined
  /// `[providers.*] drop_paste`, off the bootstrap document.
  configuredDropPaste: ConfiguredDropPaste
  // Live process's drop-paste profile from the spine; null/undefined for dormant tabs and terminals.
  launchedDropPaste: DropPasteProfile | null | undefined
  // Read via ref for tab-gone checks so spine refreshes do not rebuild the socket.
  sessionTabs: AgentTabView[] | undefined
  // Spine listing state for terminal-gone checks (false for agent panes).
  terminalListed: { now: boolean; ever: boolean }
  // True when a watcher's adopted grid overflows the host at the floor font size.
  viewerOverflow: boolean
  composeActive: boolean
  // Absent means on screen; off-screen stack parts do not make the first claim of a row.
  onScreen?: boolean
}

export type LiveSettings = { readonly current: TerminalLiveSettings }

/// Publish this render's settings for the lifecycle's closures. Call it BEFORE
/// the lifecycle hook, or an effect re-running for a new target reads stale ones.
export function useTerminalLiveSettings(
  values: TerminalLiveSettings,
): LiveSettings {
  const ref = useRef(values)
  // Layout effect with no deps so every commit updates the ref before sibling
  // layout effects (such as pane relayout) read it.
  useLayoutEffect(() => {
    ref.current = values
  })
  return ref
}
