import { renderProse } from "@/lib/prose"
import { useDux } from "@/lib/store"

/** The quiet sentence for a provider whose CLI is too old for dux to keep each tab's
 * conversation; nothing otherwise. It carries no icon, so it is a note, never a warning. */
export function ProviderTrackingNote({ provider }: { provider: string }) {
  const note = useDux().bootstrap?.provider_notes?.[provider]
  if (!note) return null
  return <span data-slot="provider-tracking-note">{renderProse(note)}</span>
}
