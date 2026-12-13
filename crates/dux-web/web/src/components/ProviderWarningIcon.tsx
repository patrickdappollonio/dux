import { CircleAlert } from "lucide-react"

import { SimpleTooltip } from "@/components/SimpleTooltip"
import { proseText, renderProse } from "@/lib/prose"
import { useDux } from "@/lib/store"

/** The exclamation beside a provider's name when dux could not find its command; nothing
 * when it was found or not yet looked for. A warning only: the provider stays selectable.
 * `focusable` is off inside a control that is itself the focus target, a select's trigger. */
export function ProviderWarningIcon({
  provider,
  focusable = true,
}: {
  provider: string
  focusable?: boolean
}) {
  const warning = useDux().bootstrap?.provider_warnings?.[provider]
  if (!warning) return null
  return (
    <SimpleTooltip content={renderProse(warning)}>
      <span
        role="img"
        aria-label={proseText(warning)}
        tabIndex={focusable ? 0 : undefined}
        className="inline-flex shrink-0 items-center rounded-sm text-dux-warning outline-none focus-visible:ring-3 focus-visible:ring-ring/50"
      >
        <CircleAlert className="size-3.5" aria-hidden="true" />
      </span>
    </SimpleTooltip>
  )
}

/** A provider's name with its warning beside it. */
export function ProviderName({
  provider,
  focusable = true,
}: {
  provider: string
  focusable?: boolean
}) {
  return (
    <span className="inline-flex min-w-0 items-center gap-1.5">
      {provider}
      <ProviderWarningIcon provider={provider} focusable={focusable} />
    </span>
  )
}
