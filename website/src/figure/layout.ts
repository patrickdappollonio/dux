import { resolveShellLayout } from "@/lib/shellLayout"

// The figure shows the workspace as a computer visitor sees it: the app's `md:` variants
// key on `data-layout`, which a static page cannot set, so the figure declares the resolver's answer.
export const FIGURE_LAYOUT = resolveShellLayout({
  width: 1440,
  screenShortSide: 900,
  coarse: false,
  choice: null,
})
