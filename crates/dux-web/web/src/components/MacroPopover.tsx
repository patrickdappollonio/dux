import { useEffect, useRef, useState } from "react"
import type * as React from "react"
import { SquarePen, SquareSlash } from "lucide-react"
import { Popover as PopoverPrimitive } from "@base-ui/react/popover"

import {
  Command,
  CommandEmpty,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
} from "@/components/ui/command"
import {
  Popover,
  PopoverContent,
  PopoverTrigger,
} from "@/components/ui/popover"
import { HeaderButton } from "@/components/HeaderButton"
import { Button } from "@/components/ui/button"
import { EmptyState } from "@/components/ui/empty"
import { MatchHighlight } from "@/components/MatchHighlight"
import { SimpleTooltip } from "@/components/SimpleTooltip"
import { targetPtyId } from "@/components/terminalAreaModel"
import { useIsCoarsePointer } from "@/hooks/use-coarse-pointer"
import { useFoldHold } from "@/hooks/use-fold-to-fit"
import { useMacrosBlockedHint } from "@/hooks/use-macros-blocked"
import { useIsMobile } from "@/hooks/use-mobile"
import { FOCUS_RING } from "@/lib/focusRing"
import { macrosForTarget } from "@/lib/macros"
import { cmdkMatchRanges } from "@/lib/searchMatch"
import { paneMacroTargetFor, usePaneMacroTarget } from "@/lib/paneMacroTarget"
import { cn } from "@/lib/utils"
import { openMacrosDialog, runMacro, useDux } from "@/lib/store"
import type { SelectedTarget } from "@/lib/store"
import type { MacroView } from "@/lib/types"

// Filterable picker that inserts a macro into target's pane without submitting.
// With `anchored`, omits its own trigger and anchors to an external control.
export function MacroPopover({
  target,
  finalFocus,
  variant = "labeled",
  anchored,
}: {
  target: SelectedTarget
  // Overrides where focus lands on close (except after a pick into the compose box).
  finalFocus?: () => HTMLElement | null
  // "labeled" renders a header button; "pill" renders an icon-only ghost button.
  variant?: "labeled" | "pill"
  // Renders without a trigger, anchored to `ref` (`variant` is ignored).
  anchored?: {
    ref: React.RefObject<HTMLElement | null>
    open: boolean
    onOpenChange: (open: boolean) => void
  }
}) {
  const { bootstrap } = useDux()
  const blocked = useMacrosBlockedHint(target)
  const [ownOpen, setOwnOpen] = useState(false)
  const open = anchored ? anchored.open : ownOpen
  const setOpen = anchored ? anchored.onOpenChange : setOwnOpen
  // The computer header does not fold its controls while this is open, nor
  // until its close has finished handing focus back.
  const settleFold = useFoldHold(open)
  // A pane that becomes blocked closes the picker, so it does not come back by
  // itself once the pane is free again.
  useEffect(() => {
    if (blocked && open) setOpen(false)
  }, [blocked, open, setOpen])
  // A blocked pane draws no popover, so no close ever finishes to say so.
  useEffect(() => {
    if (blocked) settleFold()
  }, [blocked, settleFold])
  const isMobile = useIsMobile()
  const coarsePointer = useIsCoarsePointer()
  // Refs rather than state: read synchronously during Base UI's close-focus pass.
  const pickedIntoComposeRef = useRef(false)
  const pickedIntoPtyRef = useRef(false)
  const triggerRef = useRef<HTMLButtonElement | null>(null)

  const allMacros = bootstrap?.macros ?? []
  const macros = macrosForTarget(allMacros, target)
  const pane = usePaneMacroTarget(targetPtyId(target))
  const labeled = anchored !== undefined || variant === "labeled"

  function openDialog() {
    setOpen(false)
    const anchor = anchored?.ref ?? triggerRef
    const ptyId = targetPtyId(target)
    openMacrosDialog(() => {
      const back = anchor.current
      if (back?.isConnected) return back
      return paneMacroTargetFor(ptyId)?.typingSurface() ?? null
    })
  }

  function handleRun(name: string) {
    const destination = runMacro(name, target)
    pickedIntoComposeRef.current = destination === "compose"
    pickedIntoPtyRef.current = destination === "pty"
    setOpen(false)
  }

  // Overrides Base UI's close-focus return so focus follows the pasted text;
  // coarse-pointer pills skip focusing the terminal to avoid popping the soft keyboard.
  function resolveFinalFocus(): HTMLElement | boolean | null {
    const pickedIntoPty = pickedIntoPtyRef.current
    pickedIntoPtyRef.current = false
    if (pickedIntoComposeRef.current) {
      pickedIntoComposeRef.current = false
      const composeTarget = pane?.compose?.target() ?? null
      if (composeTarget) return composeTarget
    }
    if (finalFocus) return finalFocus()
    const back = anchored?.ref.current ?? true
    if (labeled || (pickedIntoPty && !coarsePointer)) {
      return pane?.typingSurface() ?? back
    }
    return back
  }

  if (blocked) {
    // The anchored picker's menu row is disabled with the same reason.
    return anchored ? null : <DisabledTrigger variant={variant} hint={blocked} />
  }

  return (
    // Tab stays in the picker, which base-ui does only with a Close part inside
    // it; the page keeps its scroll and a click outside still dismisses it.
    <Popover
      open={open}
      onOpenChange={setOpen}
      onOpenChangeComplete={(now) => {
        if (!now) settleFold()
      }}
      modal="trap-focus"
    >
      {anchored ? null : (
        <PopoverTrigger ref={triggerRef} render={<TriggerButton shape={variant} />}>
          {pillFace(variant)}
        </PopoverTrigger>
      )}
      <PopoverContent
        anchor={anchored?.ref}
        align="end"
        // Mobile sheet uses a flex column so only the list scrolls; pb is restated
        // because tailwind-merge lets p-0 wipe the sheet's safe-area bottom padding.
        className={
          isMobile
            ? "flex flex-col overflow-hidden p-0 pb-[max(env(safe-area-inset-bottom),0.25rem)]"
            : "w-72 gap-0 p-0"
        }
        finalFocus={resolveFinalFocus}
      >
        {allMacros.length === 0 ? (
          <EmptyState size="compact" title="No macros found. Start by creating one!" />
        ) : macros.length === 0 ? (
          <EmptyState
            size="compact"
            title="No macros for this target kind. Add one via Edit macros below."
          />
        ) : (
          <MacroCommand macros={macros} autoFocus={!isMobile} onRun={handleRun} />
        )}
        {/* Carries Base UI's Close part so modal="trap-focus" stays active. */}
        <PopoverPrimitive.Close
          className="flex w-full shrink-0 items-center gap-2 border-t px-3 py-2 text-left text-sm text-muted-foreground hover:text-foreground max-md:min-h-10 pointer-coarse:min-h-10"
          onClick={openDialog}
        >
          <SquarePen className="size-3.5 shrink-0" />
          Edit macros…
        </PopoverPrimitive.Close>
      </PopoverContent>
    </Popover>
  )
}

// Controlled search state lets rows highlight cmdk matches while cmdk filters.
function MacroCommand({
  macros,
  autoFocus,
  onRun,
}: {
  macros: MacroView[]
  autoFocus: boolean
  onRun: (name: string) => void
}) {
  const [search, setSearch] = useState("")
  return (
    // min-h-0 lets the list shrink and scroll inside the capped popup.
    <Command className="min-h-0" label="Search macros">
      <CommandInput
        placeholder="Search macros…"
        autoFocus={autoFocus}
        value={search}
        onValueChange={setSearch}
      />
      {/* Arbitrary max-h-[none] (not max-h-none) so tailwind-merge overrides
          CommandList's default max-h-72; popup height caps the list instead. */}
      <CommandList className="max-h-[none] min-h-0">
        <CommandEmpty className="p-0">
          <EmptyState size="compact" title="No matching macros." />
        </CommandEmpty>
        <CommandGroup>
          {macros.map((macro) => (
            <MacroRow
              key={macro.name}
              name={macro.name}
              search={search}
              onRun={onRun}
            />
          ))}
        </CommandGroup>
      </CommandList>
    </Command>
  )
}

function MacroRow({
  name,
  search,
  onRun,
}: {
  name: string
  search: string
  onRun: (name: string) => void
}) {
  return (
    <CommandItem
      value={name}
      className="cursor-pointer"
      onSelect={() => onRun(name)}
    >
      <span className="min-w-0 flex-1 truncate">
        <MatchHighlight text={name} ranges={cmdkMatchRanges(name, search)} />
      </span>
    </CommandItem>
  )
}

type TriggerVariant = "labeled" | "pill"

// Shared by live and disabled triggers so toggling disabled does not shift layout.
function TriggerButton({
  shape,
  className,
  children,
  ...props
}: { shape: TriggerVariant } & Omit<
  React.ComponentProps<typeof Button>,
  "variant" | "size" | "toggle"
>) {
  if (shape === "pill") {
    return (
      <Button
        variant="ghost"
        size="icon"
        aria-label="Run a macro"
        {...props}
        className={cn("size-10 shrink-0 rounded-full", className)}
      >
        {children}
      </Button>
    )
  }
  return (
    <HeaderButton
      icon={<SquareSlash />}
      label="Macros…"
      aria-label="Run a macro"
      {...props}
    />
  )
}

function pillFace(variant: TriggerVariant) {
  return variant === "pill" ? <SquareSlash /> : null
}

// Focusable wrapper hosts the tooltip because disabled buttons block pointer and focus events.
function DisabledTrigger({
  variant,
  hint,
}: {
  variant: TriggerVariant
  hint: string
}) {
  return (
    <SimpleTooltip content={hint}>
      <span
        tabIndex={0}
        data-testid="macros-disabled"
        className={cn(
          "inline-flex shrink-0",
          variant === "pill" ? "rounded-full" : "rounded-lg",
          FOCUS_RING,
        )}
      >
        <TriggerButton shape={variant} disabled>
          {pillFace(variant)}
        </TriggerButton>
      </span>
    </SimpleTooltip>
  )
}
