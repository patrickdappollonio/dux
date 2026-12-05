import { act } from "@testing-library/react"
import { expect, vi } from "vitest"

// jsdom lacks `AnimationEvent`, so React listens for `webkitAnimation*` and
// Testing Library omits `animationName`; these helpers dispatch what React expects.
const STANDARD = {
  start: "animationstart",
  iteration: "animationiteration",
  end: "animationend",
} as const
const PREFIXED = {
  start: "webkitAnimationStart",
  iteration: "webkitAnimationIteration",
  end: "webkitAnimationEnd",
} as const

function fireAnimation(kind: keyof typeof STANDARD, el: Element, animationName: string) {
  const type = "AnimationEvent" in window ? STANDARD[kind] : PREFIXED[kind]
  const event = new Event(type, { bubbles: true })
  Object.defineProperty(event, "animationName", { value: animationName })
  act(() => {
    el.dispatchEvent(event)
  })
}

export const fireAnimationStart = (el: Element, animationName: string) =>
  fireAnimation("start", el, animationName)
export const fireAnimationIteration = (el: Element, animationName: string) =>
  fireAnimation("iteration", el, animationName)
export const fireAnimationEnd = (el: Element, animationName: string) =>
  fireAnimation("end", el, animationName)

// React has no handler prop for `animationcancel`, so the hook listens for it
// natively under its one standard name.
export function fireAnimationCancel(el: Element, animationName: string) {
  const event = new Event("animationcancel", { bubbles: true })
  Object.defineProperty(event, "animationName", { value: animationName })
  act(() => {
    el.dispatchEvent(event)
  })
}

// Reads transition/delay classes directly because jsdom has no stylesheet;
// `!` prevents the blink `animation` shorthand from resetting `animation-delay`.
export function expectLookEasesIn(className: string, message: string) {
  const colorMs = Number(/(?:^|\s)duration-(\d+)(?=\s|$)/.exec(className)?.[1])
  const blinkDelayMs = Number(/(?:^|\s)\[animation-delay:(\d+)ms\]!(?=\s|$)/.exec(className)?.[1])
  expect(className, message).toMatch(/(?:^|\s)transition-colors(?=\s|$)/)
  expect(colorMs, message).toBe(200)
  expect(blinkDelayMs, message).toBe(200)
}

// Stubs `getAnimations` and `animate` (absent in jsdom) for a stopped glyph
// easing back to full opacity; `eased()` resolves `finished`, `cancel()` rejects.
export function stubGlyphEase(glyph: Element) {
  let finish!: () => void
  let abort!: () => void
  const finished = new Promise<void>((resolve, reject) => {
    finish = resolve
    abort = () => reject(new DOMException("cancelled", "AbortError"))
  })
  const animate = vi.fn(() => ({ cancel: vi.fn(abort), finished }))
  Object.defineProperty(glyph, "getAnimations", {
    configurable: true,
    value: () => [{ animationName: "working-pulse" }],
  })
  Object.defineProperty(glyph, "animate", { configurable: true, value: animate })
  return {
    animate,
    eased: async () => {
      await act(async () => finish())
    },
  }
}
