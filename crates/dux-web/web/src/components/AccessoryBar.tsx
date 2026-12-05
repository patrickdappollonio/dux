import type * as React from "react"
import { ArrowDown, ArrowLeft, ArrowRight, ArrowUp } from "lucide-react"

import { Button } from "@/components/ui/button"
import { DUX_TERMINAL_FONT_STACK } from "@/lib/terminalFont"
import { cn } from "@/lib/utils"

// Drives the xterm viewport scroll rather than sending PgUp/PgDn to the PTY.
export type ScrollDir = "pageUp" | "pageDown"

interface AccessoryBarProps {
  onEsc: () => void
  onTab: () => void
  onNewline: () => void
  onArrow: (dir: "up" | "down" | "left" | "right") => void
  onScroll: (dir: ScrollDir) => void
  ctrl: boolean
  alt: boolean
  onToggleCtrl: () => void
  onToggleAlt: () => void
}

// `preventDefault` keeps focus (and the soft keyboard) on the typing surface;
// page-scroll handlers blur explicitly afterward.
function keyDown(handler: () => void) {
  return (event: React.PointerEvent) => {
    event.preventDefault()
    handler()
  }
}

// Keyboard activation: Enter or Space fires a click with `detail === 0`. A click
// following a real tap carries `detail >= 1` and is ignored, or the key fires twice.
function keyClick(handler: () => void) {
  return (event: React.MouseEvent) => {
    if (event.detail === 0) handler()
  }
}

// Drawn as SVG because a bare "⇧↵" glyph renders inconsistently across platforms.
function ShiftEnterIcon() {
  return (
    <svg
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {/* shift: an up arrow (closed outline) */}
      <path d="M6 3 L2 8 H4 V13 H8 V8 H10 Z" />
      {/* return: shaft dropping down and hooking left, with an arrowhead */}
      <path d="M22 5 V12 H13" />
      <path d="M16 9 L13 12 L16 15" />
    </svg>
  )
}

// Uses the bundled terminal stack rather than the user's configured font
// because key caps are app chrome, not terminal output.
function KeyButton({
  label,
  ariaLabel,
  pressed,
  onActivate,
  children,
}: {
  label?: string
  ariaLabel?: string
  pressed?: boolean
  onActivate: () => void
  children?: React.ReactNode
}) {
  return (
    <Button
      variant="secondary"
      aria-label={ariaLabel ?? label}
      aria-pressed={pressed}
      onPointerDown={keyDown(onActivate)}
      onClick={keyClick(onActivate)}
      style={{ fontFamily: DUX_TERMINAL_FONT_STACK }}
      className={cn(
        "h-10 min-w-0 flex-1",
        pressed && "bg-primary text-primary-foreground hover:bg-primary/80",
      )}
    >
      {children ?? label}
    </Button>
  )
}

export function AccessoryBar({
  onEsc,
  onTab,
  onNewline,
  onArrow,
  onScroll,
  ctrl,
  alt,
  onToggleCtrl,
  onToggleAlt,
}: AccessoryBarProps) {
  // No bottom safe-area padding here: MobileApp pads the shell root.
  return (
    <div
      data-debug-box="key-rows"
      className="flex shrink-0 flex-col gap-1.5 border-t bg-background px-1 py-1"
    >
      <div className="flex items-center gap-1">
        <KeyButton label="Esc" onActivate={onEsc} />
        <KeyButton label="Tab" onActivate={onTab} />
        <KeyButton
          label="Ctrl"
          pressed={ctrl}
          onActivate={onToggleCtrl}
        />
        <KeyButton
          label="Alt"
          pressed={alt}
          onActivate={onToggleAlt}
        />
        <KeyButton ariaLabel="Insert newline" onActivate={onNewline}>
          <ShiftEnterIcon />
        </KeyButton>
      </div>
      {/* Divider separates cursor arrows (keep keyboard focus) from PgUp/PgDn
          (blur keyboard) so a mistap does not dismiss the keyboard. */}
      <div className="flex items-center gap-1">
        <KeyButton ariaLabel="Left" onActivate={() => onArrow("left")}>
          <ArrowLeft />
        </KeyButton>
        <KeyButton ariaLabel="Down" onActivate={() => onArrow("down")}>
          <ArrowDown />
        </KeyButton>
        <KeyButton ariaLabel="Up" onActivate={() => onArrow("up")}>
          <ArrowUp />
        </KeyButton>
        <KeyButton
          ariaLabel="Right"
          onActivate={() => onArrow("right")}
        >
          <ArrowRight />
        </KeyButton>
        <div
          aria-hidden="true"
          className="mx-1.5 w-px shrink-0 self-stretch bg-border"
        />
        <KeyButton
          label="PgUp"
          ariaLabel="Page up"
          onActivate={() => onScroll("pageUp")}
        />
        <KeyButton
          label="PgDn"
          ariaLabel="Page down"
          onActivate={() => onScroll("pageDown")}
        />
      </div>
    </div>
  )
}
