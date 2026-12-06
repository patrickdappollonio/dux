import { type ChangeEvent, type CompositionEvent, type KeyboardEvent, useState } from "react"

import { Spinner } from "@/components/Spinner"
import { CheckboxRow } from "@/components/CheckboxRow"
import type { TextBoxWiring } from "@/components/ui/form-group"
import { Input } from "@/components/ui/input"
import { sanitizeAgentName } from "@/lib/agentName"

interface AgentNameInputProps {
  value: string
  /** Receives the raw text; the store sanitizes it. */
  onChange: (raw: string) => void
  onSubmit: () => void
  placeholder?: string
  generating: boolean
  autoFocus: boolean
  field: TextBoxWiring
}

export function AgentNameInput({
  value,
  onChange,
  onSubmit,
  placeholder,
  generating,
  autoFocus,
  field,
}: AgentNameInputProps) {
  // The text of an IME composition in progress, shown as typed: rewriting it
  // (a space turned into a dash) would break the composition.
  const [composing, setComposing] = useState<string | null>(null)

  function report(input: HTMLInputElement): void {
    const raw = input.value
    const caret = input.selectionStart ?? raw.length
    onChange(raw)
    const sanitized = sanitizeAgentName(raw)
    if (sanitized === raw) return
    const next = Math.max(0, caret - (raw.length - sanitized.length))
    // React flushes the sanitized value before dispatch ends, moving the caret
    // to the end; restore it in a microtask so fast typing beats the next key.
    queueMicrotask(() => input.setSelectionRange(next, next))
  }

  function handleChange(event: ChangeEvent<HTMLInputElement>): void {
    if (composing !== null || (event.nativeEvent as InputEvent).isComposing === true) {
      setComposing(event.target.value)
      return
    }
    report(event.target)
  }

  function handleCompositionStart(event: CompositionEvent<HTMLInputElement>): void {
    setComposing(event.currentTarget.value)
  }

  function handleCompositionEnd(event: CompositionEvent<HTMLInputElement>): void {
    setComposing(null)
    report(event.currentTarget)
  }

  function handleKeyDown(event: KeyboardEvent<HTMLInputElement>): void {
    if (event.key !== "Enter") return
    event.preventDefault()
    onSubmit()
  }

  return (
    <div className="relative">
      <Input
        {...field}
        value={composing ?? value}
        onChange={handleChange}
        onCompositionStart={handleCompositionStart}
        onCompositionEnd={handleCompositionEnd}
        onKeyDown={handleKeyDown}
        placeholder={placeholder}
        disabled={generating}
        autoFocus={autoFocus}
      />
      {generating && (
        <span className="absolute right-3 top-1/2 flex -translate-y-1/2">
          <Spinner kind="glyph" size="text" tone="muted" />
        </span>
      )}
    </div>
  )
}

interface RandomizeNameCheckboxProps {
  checked: boolean
  onToggle: () => void
  disabled?: boolean
}

export function RandomizeNameCheckbox({
  checked,
  onToggle,
  disabled,
}: RandomizeNameCheckboxProps) {
  return (
    <CheckboxRow
      id="randomize-agent-name"
      checked={checked}
      onCheckedChange={onToggle}
      disabled={disabled}
    >
      Use randomized pet name
    </CheckboxRow>
  )
}
