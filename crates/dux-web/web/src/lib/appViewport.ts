// Shell height helpers subtracting the auth banner height published by components/AuthBanners.tsx.

const APP_TOP = "var(--dux-app-top, 0px)"

// Uses 100svh when null, or the measured visual viewport height when the soft keyboard is up.
export function shellHeight(viewportHeight: number | null): string {
  return viewportHeight === null
    ? `calc(100svh - ${APP_TOP})`
    : `calc(${viewportHeight}px - ${APP_TOP})`
}

// Literal Tailwind class (not interpolated) so Tailwind's scanner emits it.
export const SHELL_HEIGHT_CLASS = "h-[calc(100svh-var(--dux-app-top,0px))]"

// Phone top inset; AuthBanners sets this variable to 0 when visible so the notch inset is not doubled.
export const SHELL_SAFE_TOP = "var(--dux-app-safe-top, env(safe-area-inset-top))"
