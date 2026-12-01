import { FormGroup } from "@/components/ui/form-group"
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { useDux } from "@/lib/store"

/**
 * The choice among the providers the server is configured with, as one field.
 * `labelled` draws the word "Provider" above it; without it, only a screen
 * reader says the word, for a dialog whose title already does.
 */
export function ProviderSelect({
  provider,
  onChange,
  labelled = false,
}: {
  provider: string
  onChange: (provider: string) => void
  labelled?: boolean
}) {
  const providers = useDux().bootstrap?.available_providers ?? []
  const words = labelled ? { label: "Provider" } : { spokenName: "Provider" }
  return (
    <FormGroup layout="stacked" control="single" {...words}>
      {(field) => (
        <Select value={provider} onValueChange={(value) => onChange(value ?? provider)}>
          <SelectTrigger {...field} className="w-full">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {providers.map((p) => (
              <SelectItem key={p} value={p}>
                {p}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      )}
    </FormGroup>
  )
}
