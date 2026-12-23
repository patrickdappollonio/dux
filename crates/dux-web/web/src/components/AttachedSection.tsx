import { DialogCallout } from "@/components/DialogCallout"
import { ErrorLine } from "@/components/ErrorLine"
import type { DrivenElsewhere } from "@/hooks/use-agent-active-elsewhere"
import {
  type AttachedBlocker,
  attachedDrivingLeadProse,
  attachedEntries,
  attachedEntryProse,
  attachedLeadProse,
} from "@/lib/attached"
import { chip, renderProse, type Prose } from "@/lib/prose"
import { useDux } from "@/lib/store"

/** Lists devices blocking a refused action as a `role="alert"` region so
 * screen readers announce the refusal when focus moves back to Cancel. */
export function AttachedSection({
  blockers,
}: {
  blockers: readonly AttachedBlocker[] | null
}) {
  const { spine } = useDux()
  if (blockers === null || blockers.length === 0) return null
  const entries = attachedEntries(blockers, spine)
  // A device that is driving is named apart: the confirm button is withheld
  // for it (`guardedConfirmAction`), so the list says what to do instead.
  const groups = [
    { lead: attachedDrivingLeadProse(), entries: entries.filter((entry) => entry.driving) },
    { lead: attachedLeadProse(), entries: entries.filter((entry) => !entry.driving) },
  ]
  return (
    <ErrorLine shape="block">
      <div className="space-y-2">
        {groups.map(({ lead, entries }, group) =>
          entries.length === 0 ? null : (
            <div key={group} className="space-y-1">
              <p>{renderProse(lead)}</p>
              <ul className="list-disc space-y-1 pl-5 text-muted-foreground">
                {entries.map((entry, index) => (
                  <li key={index}>{renderProse(attachedEntryProse(entry))}</li>
                ))}
              </ul>
            </div>
          ),
        )}
      </div>
    </ErrorLine>
  )
}

/** What of the change's target this page already knows another device drives,
 * listed before anything is sent: the server would refuse the change. */
export function DrivenElsewhereSection({ driven }: { driven: readonly DrivenElsewhere[] }) {
  if (driven.length === 0) return null
  return (
    <DialogCallout kind="caution">
      <div className="space-y-1">
        <p>{renderProse(attachedDrivingLeadProse())}</p>
        <ul className="list-disc space-y-1 pl-5 text-muted-foreground">
          {driven.map((part, index) => (
            <li key={index}>{renderProse(drivenElsewhereProse(part))}</li>
          ))}
        </ul>
      </div>
    </DialogCallout>
  )
}

function drivenElsewhereProse(part: DrivenElsewhere): Prose {
  return [
    `${part.kind} `,
    chip(part.name),
    ...(part.device === null
      ? [", driven from another device"]
      : [", driven from ", chip(part.device)]),
  ]
}
