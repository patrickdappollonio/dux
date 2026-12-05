import { Check, FileType, RotateCw, SaveAll } from "lucide-react"

import { MenuItemReason, MenuReasonsHead } from "@/components/MenuReason"
import {
  DropdownMenuItem,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
} from "@/components/ui/dropdown-menu"
import type { MenuReasonHandle } from "@/hooks/use-menu-reason"
import {
  REOPEN_CHOICES,
  SAVE_CHOICES,
  sameSaveEncoding,
  type SaveEncoding,
} from "@/lib/editorEncoding"

export function EncodingMenuRows({
  busy,
  readOnly,
  fileBusy,
  writeBlocked,
  canSave,
  current,
  onReopen,
  onSave,
}: {
  busy: MenuReasonHandle
  readOnly: MenuReasonHandle
  fileBusy: boolean
  writeBlocked: boolean
  canSave: boolean
  current: SaveEncoding
  onReopen: (encoding: string) => void
  onSave: (choice: SaveEncoding) => void
}) {
  return (
    <>
      <MenuReasonsHead reasons={[busy]} />
      <DropdownMenuSub>
        {/* Not while this tab is saving: the save's answer is about the text
            it sent, and a reopen would put a different decoding under it. */}
        <DropdownMenuSubTrigger
          disabled={fileBusy}
          aria-describedby={busy.describedBy}
        >
          <RotateCw />
          Reopen with encoding
        </DropdownMenuSubTrigger>
        <DropdownMenuSubContent className="max-h-80 overflow-y-auto">
          {REOPEN_CHOICES.map((choice) => (
            <DropdownMenuItem
              key={choice.encoding}
              aria-current={
                choice.encoding === current.encoding ? "true" : undefined
              }
              onClick={() => onReopen(choice.encoding)}
            >
              <FileType />
              {choice.label}
              {choice.encoding === current.encoding && (
                <Check className="ml-auto" />
              )}
            </DropdownMenuItem>
          ))}
        </DropdownMenuSubContent>
      </DropdownMenuSub>
      {canSave && (
        <DropdownMenuSub>
          <DropdownMenuSubTrigger
            disabled={fileBusy || writeBlocked}
            aria-describedby={
              [busy.describedBy, readOnly.describedBy]
                .filter(Boolean)
                .join(" ") || undefined
            }
          >
            <SaveAll />
            Save with encoding
          </DropdownMenuSubTrigger>
          <DropdownMenuSubContent className="max-h-80 overflow-y-auto">
            {SAVE_CHOICES.map((choice) => {
              const isCurrent = sameSaveEncoding(choice, current)
              return (
                <DropdownMenuItem
                  key={`${choice.encoding}:${choice.bom}`}
                  aria-current={isCurrent ? "true" : undefined}
                  // Saving in the current encoding is a no-op conversion that would rewrite untouched bytes.
                  disabled={isCurrent}
                  onClick={() =>
                    onSave({ encoding: choice.encoding, bom: choice.bom })
                  }
                >
                  <FileType />
                  {choice.label}
                  {isCurrent && <Check className="ml-auto" />}
                </DropdownMenuItem>
              )
            })}
          </DropdownMenuSubContent>
        </DropdownMenuSub>
      )}
      {canSave && <MenuItemReason reason={readOnly} />}
    </>
  )
}
