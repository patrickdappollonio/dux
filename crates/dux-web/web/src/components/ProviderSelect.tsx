import { FormGroup } from "@/components/ui/form-group"
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { ProviderName, ProviderRowTip } from "@/components/ProviderWarningIcon"
import { useDux } from "@/lib/store"

/** Configured provider picker; `labelled` shows a visible "Provider" label
 * instead of screen-reader-only text for dialogs whose title already names it.
 * `disabled` is the picker's own: a fieldset does not stop its list opening. */
export function ProviderSelect({
  provider,
  onChange,
  labelled = false,
  disabled = false,
}: {
  provider: string
  onChange: (provider: string) => void
  labelled?: boolean
  disabled?: boolean
}) {
  const providers = useDux().bootstrap?.available_providers ?? []
  const words = labelled ? { label: "Provider" } : { spokenName: "Provider" }
  return (
    <FormGroup layout="stacked" control="single" {...words}>
      {(field) => (
        <Select
          value={provider}
          onValueChange={(value) => onChange(value ?? provider)}
          disabled={disabled}
        >
          <ProviderRowTip provider={provider}>
            <SelectTrigger {...field} className="w-full">
              <SelectValue>
                {(value: string) => <ProviderName provider={value} within />}
              </SelectValue>
            </SelectTrigger>
          </ProviderRowTip>
          <SelectContent>
            {providers.map((p) => (
              <ProviderRowTip key={p} provider={p}>
                <SelectItem value={p}>
                  <ProviderName provider={p} within />
                </SelectItem>
              </ProviderRowTip>
            ))}
          </SelectContent>
        </Select>
      )}
    </FormGroup>
  )
}
