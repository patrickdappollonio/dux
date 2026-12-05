import type { ReactNode } from "react"
import { AlertTriangle } from "lucide-react"

import { Checkbox } from "@/components/ui/checkbox"
import { FIELD_HELP_TEXT, FIELD_LABEL_TEXT, FIELD_WARNING_TEXT } from "@/components/ui/form-text"
import { cn } from "@/lib/utils"

interface CheckboxRowProps {
  id: string
  checked: boolean
  onCheckedChange: (checked: boolean) => void
  disabled?: boolean
  children: ReactNode
  help?: ReactNode
  helpTone?: "warning"
}

// Touch target extends 13px vertically from inside the 1px border to match the
// 40px row; children sit in one span so inline chips wrap as text, not flex items.
export function CheckboxRow({
  id,
  checked,
  onCheckedChange,
  disabled,
  children,
  help,
  helpTone,
}: CheckboxRowProps) {
  const helpId = help != null ? `${id}-help` : undefined
  const row = (
    <div className="flex items-center gap-2 max-md:min-h-10 pointer-coarse:min-h-10">
      <Checkbox
        id={id}
        checked={checked}
        disabled={disabled}
        onCheckedChange={onCheckedChange}
        aria-describedby={helpId}
        className="max-md:after:-inset-y-[13px] pointer-coarse:after:-inset-y-[13px]"
      />
      <label
        htmlFor={id}
        className={cn(
          "flex min-w-0 flex-1 items-center self-stretch peer-data-disabled:cursor-not-allowed peer-data-disabled:opacity-50",
          FIELD_LABEL_TEXT,
        )}
      >
        <span className="min-w-0">{children}</span>
      </label>
    </div>
  )
  if (helpId === undefined) return row
  // The help starts under the words: the box's 16px plus the row's 8px gap.
  return (
    <div className="flex flex-col gap-1">
      {row}
      {helpTone === "warning" ? (
        <div id={helpId} className={cn("flex items-start gap-1.5 pl-6", FIELD_WARNING_TEXT)}>
          <AlertTriangle aria-hidden className="mt-0.5 size-3.5 shrink-0" />
          <span>{help}</span>
        </div>
      ) : (
        <div id={helpId} className={cn("pl-6", FIELD_HELP_TEXT)}>
          {help}
        </div>
      )}
    </div>
  )
}
