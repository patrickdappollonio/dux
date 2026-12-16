import { renderProse } from "@/lib/prose"
import { useDux } from "@/lib/store"

/** The quiet sentence for a provider whose CLI is older than the first version dux keeps
 * each tab's conversation for; nothing for any other provider. It is a note and never a
 * warning: it carries no icon, so no picker, dialog or tab strip shows it. */
export function ProviderTrackingNote({ provider }: { provider: string }) {
  const note = useDux().bootstrap?.provider_notes?.[provider]
  if (!note) return null
  return <span data-slot="provider-tracking-note">{renderProse(note)}</span>
}
