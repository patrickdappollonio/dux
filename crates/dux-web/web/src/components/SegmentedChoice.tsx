import type { ReactNode } from "react"
import { Radio } from "@base-ui/react/radio"
import { RadioGroup } from "@base-ui/react/radio-group"

import type { FieldWiring } from "@/components/ui/form-group"
import { tabsListVariants } from "@/components/ui/tabs"
import { cn } from "@/lib/utils"

// The one height token of the controls that sit together (search, New, the
// filter, the name field and its `⋯`): 32px for a mouse, 40px under a finger.
export const LIST_DETAIL_CONTROL_HEIGHT = "h-8 max-md:h-10 pointer-coarse:h-10"

export interface SegmentedChoiceOption<T extends string> {
  value: T
  label: ReactNode
}

// One choice among a few, drawn as a segmented control: a radio group, so it
// is announced as a single choice and the arrow keys move it.
export function SegmentedChoice<T extends string>({
  field,
  value,
  options,
  onChange,
  width = "full",
  disabled = false,
}: {
  field: FieldWiring
  value: T
  options: readonly SegmentedChoiceOption<T>[]
  onChange: (value: T) => void
  width?: "full" | "fit"
  disabled?: boolean
}) {
  return (
    <RadioGroup
      aria-label={field["aria-label"]}
      aria-labelledby={field["aria-labelledby"]}
      aria-describedby={field["aria-describedby"]}
      aria-invalid={field["aria-invalid"]}
      disabled={disabled}
      value={value}
      onValueChange={(next) => {
        const found = options.find((option) => option.value === next)
        if (found) onChange(found.value)
      }}
      className={cn(
        tabsListVariants(),
        "flex items-stretch min-h-8 max-md:min-h-10 pointer-coarse:min-h-10",
        width === "full" ? "w-full shrink-0" : "w-fit max-w-full",
      )}
    >
      {/* Each choice fills the group's height less 3px padding (>=34px under a
          finger), and its invisible margin reaches the edges (>=40px tap area).
          Items size from their own text (`flex-initial`/`flex-auto`, never `flex-1`),
          so uneven labels like "Send to the program" beside "Automatic" are not
          squeezed into equal columns and forced to wrap when there is room. */}
      {options.map((option) => (
        <Radio.Root
          key={option.value}
          value={option.value}
          className={cn(
            "relative inline-flex after:absolute after:inset-x-0 after:-inset-y-[3px] after:hidden max-md:after:block pointer-coarse:after:block min-w-0 self-stretch cursor-default items-center justify-center gap-1.5 rounded-md border border-transparent px-2.5 py-0.5 text-center text-sm leading-tight font-medium text-foreground/60 transition-all outline-none max-md:px-2 hover:text-foreground focus-visible:border-ring focus-visible:ring-[3px] focus-visible:ring-ring/50 focus-visible:outline-1 focus-visible:outline-ring data-disabled:pointer-events-none data-disabled:opacity-50 data-checked:bg-background data-checked:text-foreground data-checked:shadow-sm dark:text-muted-foreground dark:hover:text-foreground dark:data-checked:border-input dark:data-checked:bg-input/30 dark:data-checked:text-foreground",
            width === "full" ? "flex-auto" : "flex-initial",
          )}
        >
          {option.label}
        </Radio.Root>
      ))}
    </RadioGroup>
  )
}
