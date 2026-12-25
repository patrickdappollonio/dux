export function isApplePlatform(): boolean {
  const platform =
    (navigator as { userAgentData?: { platform?: string } }).userAgentData
      ?.platform ?? navigator.platform
  return /mac|iphone|ipad|ipod/i.test(platform)
}

/** Whether xterm forces its selection with Option, not Shift: its Mac test, which names no
 * iPad or iPhone, with `macOptionClickForcesSelection` on as the pane sets it. */
export function xtermForcesSelectionWithOption(): boolean {
  return ["Macintosh", "MacIntel", "MacPPC", "Mac68K"].includes(navigator.platform)
}
