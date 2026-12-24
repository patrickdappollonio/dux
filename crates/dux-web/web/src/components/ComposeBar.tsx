import * as React from "react"
import { useEffect, useRef } from "react"
import { CornerDownLeft } from "lucide-react"

import { ActionButton } from "@/components/ui/action-button"
import { composeBoxHeight } from "@/lib/composebar"
import { composeHardwareKeyForwards } from "@/lib/termkeys"

// Controlled textarea for composing terminal input with native autocorrect and
// IME support; Enter inserts a newline and only Send delivers to the PTY.

interface ComposeBarProps {
  value: string
  onChange: (text: string) => void
  // Delivers the buffer (empty string means a bare Enter). Return true to
  // clear the buffer, or false to keep it for retry.
  onSend: (text: string) => boolean
  // A press into the box: its frame or the field itself.
  onPress?: () => void
  inputRef?: React.RefObject<HTMLTextAreaElement | null>
  placeholder?: string
  // Receives PTY byte sequences for intercepted hardware keys (Escape, F1-F12).
  onForwardKey?: (seq: string) => void
}

// Fallback line height in px (matches leading-5) when computed style is unparseable.
const FALLBACK_LINE_HEIGHT = 20

export const TERMINAL_PLACEHOLDER = "Type a command…"

export const AGENT_PLACEHOLDER = "Write a message to the agent…"

// Measure height in JS because older iOS Safari lacks CSS field-sizing: content.
function autosize(el: HTMLTextAreaElement): void {
  // Skip measurement when empty: scrollHeight can read stale right after a send.
  if (el.value === "") {
    el.style.height = ""
    el.style.overflowY = ""
    return
  }
  el.style.height = "auto"
  const style = getComputedStyle(el)
  const { height, scrolls } = composeBoxHeight({
    lineHeight: parseFloat(style.lineHeight) || FALLBACK_LINE_HEIGHT,
    padding:
      (parseFloat(style.paddingTop) || 0) +
      (parseFloat(style.paddingBottom) || 0),
    border: el.offsetHeight - el.clientHeight,
    scrollHeight: el.scrollHeight,
  })
  el.style.height = `${height}px`
  el.style.overflowY = scrolls ? "auto" : "hidden"
}

export function ComposeBar({
  value,
  onChange,
  onSend,
  onPress,
  inputRef,
  onForwardKey,
  placeholder = TERMINAL_PLACEHOLDER,
}: ComposeBarProps) {
  const ownRef = useRef<HTMLTextAreaElement | null>(null)
  const taRef = inputRef ?? ownRef

  useEffect(() => {
    const el = taRef.current
    if (el) autosize(el)
  }, [value, taRef])

  const trySend = () => {
    if (onSend(value)) onChange("")
  }

  // Send on pointerdown with preventDefault so tapping Send keeps focus and the
  // soft keyboard open.
  const onSendPointerDown = (event: React.PointerEvent) => {
    event.preventDefault()
    trySend()
  }

  const onKeyDown = (event: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if (!onForwardKey) return
    const seq = composeHardwareKeyForwards({
      type: event.type,
      key: event.key,
      ctrlKey: event.ctrlKey,
      shiftKey: event.shiftKey,
      altKey: event.altKey,
      metaKey: event.metaKey,
      isComposing: event.nativeEvent.isComposing,
      keyCode: event.keyCode,
    })
    if (seq === null) return
    event.preventDefault()
    onForwardKey(seq)
  }

  // Redirect taps on the frame's padding into the textarea so the soft keyboard stays open.
  const onFramePointerDown = (event: React.PointerEvent) => {
    onPress?.()
    if (event.target === taRef.current) return
    event.preventDefault()
    taRef.current?.focus()
  }

  // Keyboard/AT clicks have detail === 0; ignore pointer clicks (detail >= 1)
  // because onSendPointerDown already sent.
  const onSendClick = (event: React.MouseEvent) => {
    if (event.detail === 0) trySend()
  }

  return (
    <div
      data-debug-box="compose-row"
      className="flex shrink-0 items-end gap-1.5 border-t bg-background px-1 py-1"
    >
      {/* Vertical padding lives on the frame, not the textarea, because
          textareas scroll their own padding and clip wrapped lines mid-row. */}
      <div
        onPointerDown={onFramePointerDown}
        className="flex min-h-10 min-w-0 flex-1 flex-col rounded-md border bg-background py-2 focus-within:ring-2 focus-within:ring-ring"
      >
        <textarea
          ref={taRef}
          data-debug-box="compose-textarea"
          value={value}
          onChange={(e) => onChange(e.target.value)}
          onKeyDown={onKeyDown}
          rows={1}
          placeholder={placeholder}
          aria-label="Message"
          autoComplete="off"
          autoCorrect="on"
          autoCapitalize="sentences"
          spellCheck={true}
          // text-sm avoids iOS auto-zoom via index.html's maximum-scale=1;
          // leading-5 gives autosize a parseable px line-height.
          className="w-full resize-none bg-transparent px-3 text-sm leading-5 text-foreground outline-none placeholder:text-muted-foreground"
        />
      </div>
      <ActionButton
        purpose="standard"
        size="xl"
        icon={CornerDownLeft}
        iconOnly
        data-debug-box="send-button"
        onPointerDown={onSendPointerDown}
        onClick={onSendClick}
      >
        Send
      </ActionButton>
    </div>
  )
}
