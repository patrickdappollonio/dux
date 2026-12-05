// First open jiggles width by one column to force a kernel SIGWINCH repaint; reconnect resizes once.
export type FirstFrameResizePlan = "jiggle" | "single"

export function firstFrameResizePlan(isFirstOpen: boolean): FirstFrameResizePlan {
  return isFirstOpen ? "jiggle" : "single"
}
