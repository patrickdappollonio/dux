// The first open over the alternate screen jiggles width by one column to force
// a kernel SIGWINCH repaint. A program on the main screen gets one resize: a
// width change makes a line-printing CLI clear and print its history again.
export type FirstFrameResizePlan = "jiggle" | "single"

export function firstFrameResizePlan(
  isFirstOpen: boolean,
  onAlternateScreen: boolean,
): FirstFrameResizePlan {
  return isFirstOpen && onAlternateScreen ? "jiggle" : "single"
}
