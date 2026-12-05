import { onTestFinished } from "vitest"

// Stubs `Element.prototype.getAnimations` with a pending animation until test end
// so Base UI popups stay mounted after close in jsdom (which lacks Web Animations).
export function holdCloseAnimations(): void {
  const had = Object.prototype.hasOwnProperty.call(Element.prototype, "getAnimations")
  const before = Element.prototype.getAnimations
  const running = { finished: new Promise<never>(() => {}) } as unknown as Animation
  Element.prototype.getAnimations = () => [running]
  onTestFinished(() => {
    if (had) Element.prototype.getAnimations = before
    else delete (Element.prototype as Partial<Element>).getAnimations
  })
}
