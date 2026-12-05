// Marks the app page layer beneath overlays (offline cover, sign-in gate, toasts).
export const PAGE_LAYER_ATTR = "data-dux-page"

export function isInPage(target: Element): boolean {
  return target.closest(`[${PAGE_LAYER_ATTR}]`) !== null
}
