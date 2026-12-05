import * as React from "react"
import { Search } from "lucide-react"

type SearchFieldInputProps = Omit<
  React.ComponentProps<"input">,
  "type" | "className" | "style" | "value" | "onChange" | "placeholder" | "aria-label" | "aria-labelledby" | "ref"
>

export interface SearchFieldProps extends SearchFieldInputProps {
  value: string
  onChange: (value: string) => void
  /** The field's accessible name. */
  label: string
  /** What the empty field says; the label when left out. */
  placeholder?: string
  /** Escape behavior: `passes` leaves the text alone; `clears` empties it and
   * lets the key propagate. */
  escape?: "passes" | "clears"
  inputRef?: React.Ref<HTMLInputElement>
}

/** Search/filter input rendered as `type="text"` (not `search`, which clears on
 * Escape invisibly and adds a Chromium clear button). */
export function SearchField({
  value,
  onChange,
  label,
  placeholder,
  escape = "passes",
  inputRef,
  onKeyDown,
  ...inputProps
}: SearchFieldProps) {
  return (
    <label className="flex min-h-8 w-full min-w-0 items-center gap-2 rounded-md border border-input bg-input/30 px-3 transition-colors has-[input:focus-visible]:border-ring has-[input:focus-visible]:ring-3 has-[input:focus-visible]:ring-ring/50 max-md:min-h-10 pointer-coarse:min-h-10">
      <Search aria-hidden className="size-4 shrink-0 text-muted-foreground" />
      <input
        role="searchbox"
        enterKeyHint="search"
        {...inputProps}
        ref={inputRef}
        type="text"
        value={value}
        onChange={(event) => onChange(event.target.value)}
        onKeyDown={(event) => {
          onKeyDown?.(event)
          if (escape === "clears" && event.key === "Escape" && !event.defaultPrevented && value !== "") {
            onChange("")
          }
        }}
        placeholder={placeholder ?? label}
        aria-label={label}
        // text-base below md prevents iOS Safari from zooming on focus.
        className="min-w-0 flex-1 self-stretch bg-transparent text-base outline-none placeholder:text-muted-foreground md:text-sm"
      />
    </label>
  )
}
