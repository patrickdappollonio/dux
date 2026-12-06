import { useState } from "react"

import { ConfirmRefusal } from "@/components/ConfirmRefusal"
import { Modal, useHeldWhileClosed, useModalLifetime } from "@/components/modal"
import { ProviderSelect } from "@/components/ProviderSelect"
import { InlineCode } from "@/components/ui/inline-code"
import { useConfirmWait } from "@/hooks/use-confirm-wait"
import {
  changeAgentProvider,
  closeChangeProvider,
  useDux,
} from "@/lib/store"
import { sessionLabel, workspacePlace } from "@/lib/agentWorkspace"

export function ChangeProviderDialog() {
  const { changeProviderTarget } = useDux()
  const open = changeProviderTarget !== null
  const life = useModalLifetime(open)
  return life.mounted ? (
    <ChangeProviderForm key={life.epoch} open={open} onClosed={life.onClosed} />
  ) : null
}

function ChangeProviderForm({ open, onClosed }: { open: boolean; onClosed: () => void }) {
  const { changeProviderTarget, spine } = useDux()
  // The agent this open is about, kept while the close animates.
  const [targetId] = useState(changeProviderTarget)
  // Held across close so a change landing mid-animation does not disable submit.
  const session = useHeldWhileClosed(
    open,
    spine?.sessions.find((s) => s.id === targetId),
  )
  const place = session ? workspacePlace(session.workspace) : "worktree"
  const [provider, setProvider] = useState<string>(() => session?.provider ?? "")
  const unchanged = session === undefined || provider === session.provider
  const { pending, refusal, confirm } = useConfirmWait(open, targetId, provider)

  async function handleSave() {
    if (session === undefined || pending) return
    if (provider === session.provider) {
      closeChangeProvider()
      return
    }
    if (await confirm(() => changeAgentProvider(session.id, provider))) closeChangeProvider()
  }

  return (
    <Modal
      kind="form"
      open={open}
      vanished={open && session === undefined}
      onClose={closeChangeProvider}
      row={targetId === null ? null : { sessionId: targetId }}
      onClosed={onClosed}
      title={
        session ? (
          <>
            Change provider: <InlineCode>{sessionLabel(session)}</InlineCode>
          </>
        ) : (
          "Change provider"
        )
      }
      description={
        <>
          <span>
            Choose which CLI this agent&rsquo;s first tab runs. Its other tabs keep their own.
            Nothing changes right now: what is running keeps its current provider until you stop
            it and start it again.
          </span>
          <br />
          <br />
          <span>
            The next time it starts, it runs the provider you pick here. If that provider has
            worked in this {place} before and can pick up where it left off, dux continues that
            conversation, unless another tab of this agent is already running the same provider.
            Otherwise it starts a new one.
          </span>
        </>
      }
      submit={{
        label: "Change provider",
        tone: "primary",
        onSelect: () => void handleSave(),
        busy: pending,
        disabledReason: unchanged ? "Pick a provider other than the one this agent uses." : null,
      }}
    >
      <ProviderSelect provider={provider} onChange={setProvider} disabled={pending} />
      <ConfirmRefusal refusal={refusal} />
    </Modal>
  )
}
