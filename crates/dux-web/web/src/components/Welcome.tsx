import { useState } from "react"
import type { ReactNode } from "react"

import { useDux } from "@/lib/store"

// Matches `ASCII_LOGO` in `crates/dux-tui/src/app/render.rs`; trailing spaces
// keep every line 33 columns wide so `<pre>` centers cleanly.
const TEXT_LOGO = [
  "       ░██                       ",
  "       ░██                       ",
  " ░████████ ░██    ░██ ░██    ░██ ",
  "░██    ░██ ░██    ░██  ░██  ░██  ",
  "░██    ░██ ░██    ░██   ░█████   ",
  "░██   ░███ ░██   ░███  ░██  ░██  ",
  " ░█████░██  ░█████░██ ░██    ░██ ",
].join("\n")

function TipText({ tip }: { tip: string }) {
  const parts = tip.split("`")
  return (
    <>
      {parts.map((part, i) =>
        i % 2 === 1 ? (
          <span key={i} className="font-medium text-foreground">
            {part}
          </span>
        ) : (
          <span key={i}>{part}</span>
        ),
      )}
    </>
  )
}

// Idle welcome screen with an optional `action` slot (e.g. dormant tabs).
// Scrolls instead of clipping when `action` is set so the button stays reachable.
export function Welcome({ action }: { action?: ReactNode } = {}) {
  const tips = useDux().bootstrap?.welcome_tips ?? []
  // Fraction instead of index so the pick still works when `tips` arrives after mount.
  const [tipFraction] = useState(() => Math.random())
  const tip =
    tips.length > 0
      ? tips[Math.floor(tipFraction * tips.length) % tips.length]
      : null

  return (
    <div
      className={
        action
          ? "flex h-full min-h-0 w-full select-none flex-col overflow-y-auto"
          : "flex h-full w-full select-none flex-col items-center justify-center overflow-hidden"
      }
    >
      <div
        className={
          action
            ? "my-auto flex flex-col items-center gap-3 px-4 py-6"
            : "flex flex-col items-center gap-3"
        }
      >
        <img
          src="/dux-logo.png"
          alt=""
          aria-hidden
          className="size-28 object-contain"
        />
        <pre
          aria-label="dux"
          className="font-blocks text-[11px] leading-[1.15] text-muted-foreground"
        >
          {TEXT_LOGO}
        </pre>
        {tip && (
          <p className="mt-6 max-w-md px-6 text-center text-sm text-muted-foreground">
            <TipText tip={tip} />
          </p>
        )}
        {action}
      </div>
    </div>
  )
}
