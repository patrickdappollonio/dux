// Resolves phone vs. computer shell layout from viewport, screen, pointer, and a
// per-device localStorage override; drives `useIsMobile` and `<html data-layout>`.

/** Narrower than this is the phone layout, whatever the pointer. */
export const MOBILE_BREAKPOINT = 768

/**
 * Max CSS px on `screen`'s short side for a coarse-pointer phone (phones <=430, tablets >=600).
 * Uses `screen` rather than viewport height so soft keyboards and rotation do not flip tablets.
 */
export const SHORT_SCREEN_MAX = 500

/** The `localStorage` key for the person's choice on this device. */
export const LAYOUT_CHOICE_KEY = "dux:layout"

export type ShellLayout = "phone" | "computer"

export interface ShellLayoutInputs {
  /** The layout viewport's width in CSS px. */
  width: number
  /** The screen's shorter side in CSS px; 0 when the browser does not say. */
  screenShortSide: number
  /** Whether touch is the primary pointer. */
  coarse: boolean
  /** The person's choice on this device, or null to choose automatically. */
  choice: ShellLayout | null
}

export function resolveShellLayout(inputs: ShellLayoutInputs): ShellLayout {
  if (inputs.choice !== null) return inputs.choice
  if (inputs.width < MOBILE_BREAKPOINT) return "phone"
  // An unknown screen size (0) is not a short one.
  const shortScreen =
    inputs.screenShortSide > 0 && inputs.screenShortSide < SHORT_SCREEN_MAX
  return inputs.coarse && shortScreen ? "phone" : "computer"
}

const COARSE_POINTER_QUERY = "(pointer: coarse)"

function coarsePointer(): boolean {
  if (typeof window.matchMedia !== "function") return false
  return window.matchMedia(COARSE_POINTER_QUERY).matches
}

function screenShortSide(): number {
  const s = typeof screen === "undefined" ? undefined : screen
  if (!s) return 0
  return Math.min(s.width || 0, s.height || 0)
}

// Reading `localStorage` throws SecurityError when site data is blocked.
function storage(): Storage | null {
  try {
    return typeof localStorage === "undefined" ? null : localStorage
  } catch {
    return null
  }
}

let fallback: ShellLayout | null = null
let memoryOnly = false

/** The person's choice on this device; only a value this module wrote counts. */
export function readLayoutChoice(): ShellLayout | null {
  if (memoryOnly) return fallback
  let raw: string | null
  try {
    const store = storage()
    if (!store) return fallback
    raw = store.getItem(LAYOUT_CHOICE_KEY)
  } catch {
    return fallback
  }
  return raw === "phone" || raw === "computer" ? raw : null
}

interface Answer {
  layout: ShellLayout
  choice: ShellLayout | null
  phoneDevice: boolean
  narrowComputer: boolean
}

function computeAnswer(): Answer {
  const choice = readLayoutChoice()
  const device = {
    width: window.innerWidth,
    screenShortSide: screenShortSide(),
    coarse: coarsePointer(),
  }
  const layout = resolveShellLayout({ ...device, choice })
  return {
    layout,
    choice,
    phoneDevice: isPhoneHardware(device),
    narrowComputer: layout === "computer" && device.width < MOBILE_BREAKPOINT,
  }
}

// Falls back to window width only when screen size is unavailable; split-view tablets have narrow windows.
function isPhoneHardware(device: Omit<ShellLayoutInputs, "choice">): boolean {
  if (!device.coarse) return false
  if (device.screenShortSide > 0) return device.screenShortSide < SHORT_SCREEN_MAX
  return device.width < MOBILE_BREAKPOINT
}

// Listeners and cache are active only while subscribed so bursty resizes share one listener set.
const listeners = new Set<() => void>()
let cached: Answer | null = null
let detach: (() => void) | null = null

function refresh(): void {
  if (cached === null) return
  const next = computeAnswer()
  if (
    next.layout === cached.layout &&
    next.choice === cached.choice &&
    next.phoneDevice === cached.phoneDevice &&
    next.narrowComputer === cached.narrowComputer
  ) {
    return
  }
  cached = next
  for (const listener of [...listeners]) listener()
}

function attach(): () => void {
  const onStorage = (event: StorageEvent) => {
    if (event.key === LAYOUT_CHOICE_KEY || event.key === null) refresh()
  }
  const mql =
    typeof window.matchMedia === "function"
      ? window.matchMedia(COARSE_POINTER_QUERY)
      : null
  window.addEventListener("resize", refresh)
  window.addEventListener("storage", onStorage)
  mql?.addEventListener("change", refresh)
  return () => {
    window.removeEventListener("resize", refresh)
    window.removeEventListener("storage", onStorage)
    mql?.removeEventListener("change", refresh)
  }
}

function answer(): Answer {
  return cached ?? computeAnswer()
}

/** Store the choice, or `null` to choose automatically again. */
export function setLayoutChoice(next: ShellLayout | null): void {
  fallback = next
  try {
    const store = storage()
    if (store) {
      if (next === null) store.removeItem(LAYOUT_CHOICE_KEY)
      else store.setItem(LAYOUT_CHOICE_KEY, next)
      memoryOnly = false
    }
  } catch {
    memoryOnly = true
  } finally {
    refresh()
  }
}

/** The layout this device shows right now. Outside a browser: the computer's. */
export function currentShellLayout(): ShellLayout {
  if (typeof window === "undefined") return "computer"
  return answer().layout
}

/** The person's choice on this device as the layout last read it. */
export function currentLayoutChoice(): ShellLayout | null {
  if (typeof window === "undefined") return null
  return answer().choice
}

/** Whether this device is phone hardware (coarse pointer + short screen), ignoring layout overrides. */
export function isPhoneDevice(): boolean {
  if (typeof window === "undefined") return false
  return answer().phoneDevice
}

/** Whether the computer layout is forced inside a viewport narrower than `MOBILE_BREAKPOINT`. */
export function isNarrowComputerLayout(): boolean {
  if (typeof window === "undefined") return false
  return answer().narrowComputer
}

/** Subscribe to layout, choice, or hardware changes; invokes `listener` only when values change. */
export function subscribeShellLayout(listener: () => void): () => void {
  if (listeners.size === 0) {
    cached = computeAnswer()
    detach = attach()
  }
  listeners.add(listener)
  return () => {
    if (!listeners.delete(listener) || listeners.size > 0) return
    detach?.()
    detach = null
    cached = null
  }
}

/**
 * Sync `<html data-layout>` for Tailwind's `md:`/`max-md:` variants (`layoutVariants.ts`).
 * Call before the first render so the initial paint uses the resolved layout.
 */
export function installShellLayoutAttribute(doc: Document): () => void {
  const apply = () => {
    const next = currentShellLayout()
    if (doc.documentElement.dataset.layout !== next) {
      doc.documentElement.dataset.layout = next
    }
  }
  apply()
  return subscribeShellLayout(apply)
}
