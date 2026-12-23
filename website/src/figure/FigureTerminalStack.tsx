import type { ReactNode } from "react"

import { TerminalInputRows } from "@/components/terminal/partPieces"
import { channel } from "@/components/terminal/channels"
import type { InputSurface } from "@/components/terminal/inputSurface"

// What the app's lazily loaded terminal module renders, for a build-time picture of the
// phone: the agent's part is an empty `data-hero-term` the hero fills with the recording,
// with the phone's key rows and compose bar under it, laid out as the app's stack lays them out.

const noop = () => {}

const STILL_INPUT: InputSurface = {
  ctrl: false,
  alt: false,
  mods: channel<{ ctrl: boolean; alt: boolean }>({ ctrl: false, alt: false }),
  composeText: "",
  setComposeText: noop,
  focusTypingSurface: noop,
  typingSurfaceHasFocus: () => false,
  insertComposeText: noop,
  sendCompose: () => false,
  sendSeq: noop,
  onArrow: noop,
  sendNewline: noop,
  toggleCtrl: noop,
  toggleAlt: noop,
  onScroll: noop,
  onRightClickPaste: noop,
}

interface StackProps {
  arrange?: (rendered: Record<string, ReactNode>, typingTarget: string | null) => ReactNode
  typingTarget: string | null
}

export function LazyTerminalStack({ arrange, typingTarget }: StackProps) {
  const agent = <div data-hero-term="" className="min-h-0 flex-1 overflow-hidden bg-background" />
  return (
    <div className="flex h-full w-full flex-col bg-background">
      <div className="relative flex min-h-0 w-full flex-1 flex-col">
        {arrange ? arrange({ agent }, typingTarget) : agent}
      </div>
      <TerminalInputRows
        accessoryBarShown
        composeBarShown
        input={STILL_INPUT}
        composeInputRef={{ current: null }}
        kind="agent"
      />
    </div>
  )
}

export function LazyTerminalPane() {
  return null
}
