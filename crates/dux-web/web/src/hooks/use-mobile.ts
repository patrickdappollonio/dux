import * as React from "react"

import {
  currentShellLayout,
  currentLayoutChoice,
  isNarrowComputerLayout,
  isPhoneDevice,
  subscribeShellLayout,
  type ShellLayout,
} from "@/lib/shellLayout"

export { MOBILE_BREAKPOINT } from "@/lib/shellLayout"

/** Non-hook check for whether the active shell layout is phone (false outside a browser). */
export function isMobileViewport(): boolean {
  return currentShellLayout() === "phone"
}

export function useIsMobile() {
  return React.useSyncExternalStore(subscribeShellLayout, isMobileViewport, () => false)
}

/** The person's layout choice on this device, live; null while automatic. */
export function useLayoutChoice(): ShellLayout | null {
  return React.useSyncExternalStore(subscribeShellLayout, currentLayoutChoice, () => null)
}

/** Whether this device is a phone whatever layout is chosen, live. */
export function useIsPhoneDevice(): boolean {
  return React.useSyncExternalStore(subscribeShellLayout, isPhoneDevice, () => false)
}

export function useIsNarrowComputerLayout(): boolean {
  return React.useSyncExternalStore(subscribeShellLayout, isNarrowComputerLayout, () => false)
}
