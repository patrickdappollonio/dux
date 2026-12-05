import type * as React from "react"

// Shared mobile bottom-sheet styles for dropdowns, context menus, and popovers.
// Base UI merges Positioner `style` last, letting this override floating placement.
export const SHEET_POSITIONER_STYLE: React.CSSProperties = {
  position: "fixed",
  top: "auto",
  left: 0,
  right: 0,
  bottom: 0,
  transform: "none",
}

export const MENU_ITEM_TOUCH_HEIGHT_CLASS = "md:pointer-coarse:min-h-10 md:not-pointer-coarse:min-h-0"

// Covers the gap above the 85dvh sheet; base-ui dismisses on outside press without a click handler.
export const SHEET_BACKDROP_CLASS =
  "fixed inset-0 z-50 bg-black/10 supports-backdrop-filter:backdrop-blur-sm transition-opacity duration-150 data-starting-style:opacity-0 data-ending-style:opacity-0 motion-reduce:transition-none"

// motion-reduce:animate-none! outranks data-open/data-closed so base-ui finishes transitions immediately.
export const SHEET_POPUP_CLASS =
  "z-50 max-h-[85dvh] w-full overflow-x-hidden overflow-y-auto overscroll-contain rounded-t-2xl bg-popover p-1 pb-[max(env(safe-area-inset-bottom),0.25rem)] text-popover-foreground shadow-lg ring-1 ring-foreground/10 outline-none duration-200 data-open:animate-in data-open:fade-in-0 data-open:slide-in-from-bottom data-closed:animate-out data-closed:fade-out-0 data-closed:slide-out-to-bottom data-closed:overflow-hidden motion-reduce:animate-none!"
