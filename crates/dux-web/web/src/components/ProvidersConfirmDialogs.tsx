import { Fragment, useState } from "react"
import type { ReactNode } from "react"

import { Modal, useHeldWhileClosed } from "@/components/modal"
import { isProviderInUse, type DraftProvider } from "@/components/providersDraft"
import { LIST_DETAIL_CONTROL_HEIGHT } from "@/components/SegmentedChoice"
import { FormGroup } from "@/components/ui/form-group"
import { InlineCode } from "@/components/ui/inline-code"
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { cn } from "@/lib/utils"

function renderNameChips(names: readonly string[]): ReactNode {
  return names.map((name, index) => (
    <Fragment key={`${name}:${index}`}>
      {index > 0 ? (index === names.length - 1 ? " and " : ", ") : null}
      <InlineCode>{name}</InlineCode>
    </Fragment>
  ))
}

function uniqueTabAgentNames(provider: DraftProvider): string[] {
  const seen = new Set<string>()
  const names: string[] = []
  for (const tab of provider.usage.tabs) {
    if (seen.has(tab.agent_name)) continue
    seen.add(tab.agent_name)
    names.push(tab.agent_name)
  }
  return names
}

/**
 * Confirmation before reverting a built-in provider to dux's shipped settings.
 * Kept as a sibling of the editor modal so it draws its own backdrop.
 */
export function ConfirmResetProvider({
  provider: live,
  onCancel,
  onConfirm,
  finalFocus,
}: {
  provider: DraftProvider | null
  onCancel: () => void
  onConfirm: () => void
  finalFocus?: () => HTMLElement | boolean
}) {
  const provider = useHeldWhileClosed(live !== null, live)
  const name = provider?.name ?? ""
  return (
    <Modal
      kind="confirm"
      open={live !== null}
      onClose={onCancel}
      title="Put back the shipped values?"
      description={
        <>
          <InlineCode>{name}</InlineCode> goes back to the settings dux ships with.{" "}
          <InlineCode>config.toml</InlineCode> is updated when you save.
        </>
      }
      cancelLabel="Cancel"
      confirm={{
        label: "Put back shipped values",
        tone: "destructive",
        onSelect: onConfirm,
      }}
      finalFocus={finalFocus}
    />
  )
}

export interface DefaultCandidate {
  key: number
  name: string
}

/**
 * Confirmation before removing a custom provider from the draft. Lists live
 * usage when anything references it, and requires picking a replacement default
 * when deleting the current default for new agents.
 */
export function ConfirmDeleteProvider({
  provider: live,
  isDefault: liveIsDefault,
  defaultProviderName,
  candidates,
  onCancel,
  onConfirm,
  finalFocus,
}: {
  provider: DraftProvider | null
  isDefault: boolean
  defaultProviderName: string
  candidates: readonly DefaultCandidate[]
  onCancel: () => void
  onConfirm: (nextDefaultKey: number | null) => void
  finalFocus: () => HTMLElement | boolean
}) {
  const isOpen = live !== null
  const provider = useHeldWhileClosed(isOpen, live)
  const isDefault = useHeldWhileClosed(isOpen, liveIsDefault)
  const heldCandidates = useHeldWhileClosed(isOpen, candidates)
  const heldDefaultName = useHeldWhileClosed(isOpen, defaultProviderName)

  // Reset the replacement picker on open, not on close, so the chosen value stays steady while fading out.
  const [wasOpen, setWasOpen] = useState(isOpen)
  const [openedKey, setOpenedKey] = useState<number | null>(live?.key ?? null)
  const [pickedKey, setPickedKey] = useState<number | null>(null)
  if (isOpen && (!wasOpen || live.key !== openedKey)) {
    setWasOpen(true)
    setOpenedKey(live.key)
    setPickedKey(null)
  } else if (!isOpen && wasOpen) {
    setWasOpen(false)
  }

  const displayName = provider ? provider.name.trim() || provider.originName || "" : ""
  const inUse = provider !== null && isProviderInUse(provider.usage, isDefault)
  const pickedCandidate =
    pickedKey === null ? null : (heldCandidates.find((c) => c.key === pickedKey) ?? null)
  const targetDefaultName = isDefault ? (pickedCandidate?.name ?? null) : heldDefaultName

  const projectNames = provider?.usage.projects.map((p) => p.name) ?? []
  const agentNames = provider?.usage.agents.map((a) => a.name) ?? []
  const tabCount = provider?.usage.tabs.length ?? 0
  const tabAgentNames = provider ? uniqueTabAgentNames(provider) : []

  const confirmDisabledReason =
    isDefault && pickedCandidate === null
      ? "Pick a new default provider for new agents first."
      : null

  if (!inUse) {
    return (
      <Modal
        kind="confirm"
        open={live !== null}
        onClose={onCancel}
        title="Delete this provider?"
        description={
          provider?.originName !== null ? (
            <>
              Nothing uses <InlineCode>{displayName}</InlineCode>. It leaves the list now and is
              removed from <InlineCode>config.toml</InlineCode> when you save.
            </>
          ) : displayName !== "" ? (
            <>
              <InlineCode>{displayName}</InlineCode> has not been saved yet. Deleting it removes it
              from this draft.
            </>
          ) : (
            "This untitled provider has not been saved yet. Deleting it removes it from this draft."
          )
        }
        cancelLabel="Cancel"
        confirm={{
          label: "Delete",
          tone: "destructive",
          onSelect: () => onConfirm(null),
        }}
        finalFocus={finalFocus}
      />
    )
  }

  return (
    <Modal
      kind="confirm"
      open={live !== null}
      onClose={onCancel}
      title="Delete this provider?"
      description={
        displayName !== "" ? (
          <>
            <InlineCode>{displayName}</InlineCode> is currently in use:
          </>
        ) : (
          "This untitled provider is currently in use:"
        )
      }
      cancelLabel="Cancel"
      confirm={{
        label: "Delete",
        tone: "destructive",
        disabledReason: confirmDisabledReason,
        onSelect: () => onConfirm(isDefault ? (pickedCandidate?.key ?? null) : null),
      }}
      finalFocus={finalFocus}
    >
      <div className="flex flex-col gap-3 text-sm">
        <ul className="list-disc space-y-1 pl-5 text-foreground">
          {isDefault ? <li>Default provider for new agents</li> : null}
          {projectNames.length > 0 ? (
            <li>
              {projectNames.length === 1 ? "Default for project " : "Default for projects "}
              {renderNameChips(projectNames)}
            </li>
          ) : null}
          {agentNames.length > 0 ? (
            <li>
              {agentNames.length === 1 ? "Used by agent " : "Used by agents "}
              {renderNameChips(agentNames)}
            </li>
          ) : null}
          {tabCount > 0 ? (
            <li>
              {tabCount === 1 ? "1 tab in " : `${tabCount} tabs in `}
              {renderNameChips(tabAgentNames)}
            </li>
          ) : null}
        </ul>

        {isDefault ? (
          <FormGroup
            layout="stacked"
            control="named"
            label="New default provider"
            help="Used for new agents and for anything moving off this provider."
          >
            {(field) => (
              <Select
                value={pickedCandidate === null ? "" : String(pickedCandidate.key)}
                onValueChange={(value) => {
                  if (!value) {
                    setPickedKey(null)
                    return
                  }
                  const parsed = Number(value)
                  setPickedKey(Number.isFinite(parsed) ? parsed : null)
                }}
              >
                <SelectTrigger
                  {...field}
                  className={cn("w-full", LIST_DETAIL_CONTROL_HEIGHT)}
                >
                  <SelectValue>
                    {pickedCandidate ? pickedCandidate.name : "Choose a provider…"}
                  </SelectValue>
                </SelectTrigger>
                <SelectContent>
                  {heldCandidates.map((candidate) => (
                    <SelectItem key={candidate.key} value={String(candidate.key)}>
                      {candidate.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            )}
          </FormGroup>
        ) : null}

        <p className="text-muted-foreground">
          {targetDefaultName !== null ? (
            <>
              When you save, everything above moves to <InlineCode>{targetDefaultName}</InlineCode>.
            </>
          ) : (
            "When you save, everything above moves to the new default provider you pick here."
          )}{" "}
          Running agents keep running what they started and use the new provider from their next
          start. A moved agent starts a new conversation there.
        </p>
      </div>
    </Modal>
  )
}
