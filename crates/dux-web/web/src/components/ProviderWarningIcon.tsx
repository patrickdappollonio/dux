import { Tooltip as TooltipPrimitive } from "@base-ui/react/tooltip"
import { CircleAlert } from "lucide-react"
import { useEffect, useRef, useState, type ReactElement, type ReactNode } from "react"

import { SimpleTooltip } from "@/components/SimpleTooltip"
import { Tooltip, TooltipContent, TooltipProvider } from "@/components/ui/tooltip"
import { chip, prose, proseText, renderProse } from "@/lib/prose"
import { useDux } from "@/lib/store"
import { cn } from "@/lib/utils"

const ICON_CLASS = "inline-flex shrink-0 items-center rounded-sm text-dux-warning outline-none"

/** The exclamation beside a provider's name when dux could not find its command; nothing
 * when it was found or not yet looked for. A warning only: the provider stays selectable.
 * `within` is set inside a control that has its own action (a select's option or trigger,
 * a menu item, a button): there the icon is not a tab stop, and a click on it reads the
 * warning without reaching the control. Pair it with `ProviderRowTip` on the control, which
 * is how a keyboard reads the warning there. */
export function ProviderWarningIcon({
  provider,
  within = false,
}: {
  provider: string
  within?: boolean
}) {
  const warning = useDux().bootstrap?.provider_warnings?.[provider]
  if (!warning) return null
  if (within) {
    return <WithinIcon label={proseText(warning)} sentence={renderProse(warning)} />
  }
  return (
    <SimpleTooltip content={renderProse(warning)}>
      <span
        role="img"
        aria-label={proseText(warning)}
        tabIndex={0}
        className={cn(ICON_CLASS, "focus-visible:ring-3 focus-visible:ring-ring/50")}
      >
        <CircleAlert className="size-3.5" aria-hidden="true" />
      </span>
    </SimpleTooltip>
  )
}

/** The icon inside a control: a press on it opens the sentence and goes no further. The
 * sentence opens beside the menu row the icon is in, so it lies over no other row. */
function WithinIcon({ label, sentence }: { label: string; sentence: ReactNode }) {
  const [open, setOpen] = useState(false)
  const icon = useRef<HTMLSpanElement | null>(null)
  useEffect(() => {
    if (!open) return
    const close = (event: PointerEvent) => {
      if (!icon.current?.contains(event.target as Node)) setOpen(false)
    }
    document.addEventListener("pointerdown", close)
    return () => document.removeEventListener("pointerdown", close)
  }, [open])
  return (
    <SimpleTooltip
      content={sentence}
      side="right"
      anchor={() => icon.current?.closest('[role="menuitem"],[role="option"]') ?? icon.current}
      open={open}
      onOpenChange={setOpen}
    >
      <span
        ref={icon}
        role="img"
        aria-label={label}
        className={ICON_CLASS}
        onClick={(event) => {
          event.stopPropagation()
          setOpen(true)
        }}
        onMouseUp={(event) => event.stopPropagation()}
      >
        <CircleAlert className="size-3.5" aria-hidden="true" />
      </span>
    </SimpleTooltip>
  )
}

/** A provider's name with its warning beside it; see `ProviderWarningIcon` for `within`. */
export function ProviderName({
  provider,
  within = false,
}: {
  provider: string
  within?: boolean
}) {
  return (
    <span className="inline-flex min-w-0 items-center gap-1.5">
      {provider}
      <ProviderWarningIcon provider={provider} within={within} />
    </span>
  )
}

/** Makes a control that shows `provider` (a select's option or trigger, a menu item, a
 * button) say the provider's warning when a keyboard reaches it, which the icon inside it
 * cannot do for being no tab stop. A pointer reads it on the icon, so hover opens nothing
 * here. The tooltip stays mounted whether or not there is a warning, so a look that lands
 * while the control is in use does not replace the control. */
export function ProviderRowTip({
  provider,
  children,
}: {
  provider: string
  children: ReactElement
}) {
  const warning = useDux().bootstrap?.provider_warnings?.[provider]
  return (
    <TooltipProvider delay={300}>
      <Tooltip
        disabled={!warning}
        onOpenChange={(next, details) => {
          if (next && details.reason === "trigger-hover") details.cancel()
        }}
      >
        {/* The bare trigger: the shared one stamps its own data-slot over the row's. */}
        <TooltipPrimitive.Trigger render={children} />
        <TooltipContent side="right">{warning ? renderProse(warning) : null}</TooltipContent>
      </Tooltip>
    </TooltipProvider>
  )
}

/** The line a dialog that starts an agent carries when the provider it will start has a
 * warning: which provider starts, with the warning beside it. Nothing otherwise. */
export function StartsProviderNote({ provider }: { provider: string }) {
  if (!useDux().bootstrap?.provider_warnings?.[provider]) return null
  return (
    <p className="flex flex-wrap items-center gap-1.5 text-sm text-muted-foreground">
      Starts {renderProse(prose`${chip(provider)}`)}
      <ProviderWarningIcon provider={provider} />
    </p>
  )
}
