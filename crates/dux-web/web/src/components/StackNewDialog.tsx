import { Plus, SquareTerminal } from "lucide-react"
import { useState, type ReactNode } from "react"

import { IconTile } from "@/components/IconTile"
import { ExplainedWhenDisabled } from "@/components/ExplainedWhenDisabled"
import { Modal, useHeldWhileClosed } from "@/components/modal"
import { HeaderButton } from "@/components/HeaderButton"
import { ProviderIcon } from "@/components/ProviderIcon"
import { ProviderRowTip, ProviderWarningIcon } from "@/components/ProviderWarningIcon"
import { useFoldHold } from "@/hooks/use-fold-to-fit"
import { InlineCode } from "@/components/ui/inline-code"
import {
  addToAgentBlockHint,
  useAgentChangeBlock,
  useRowDriverLabel,
} from "@/hooks/use-agent-active-elsewhere"
import { defaultProviderForSession } from "@/lib/agentTabs"
import { workspacePlace } from "@/lib/agentWorkspace"
import { DEFAULT_AGENT_TABS_MAX } from "@/lib/bootstrapApi"
import { providerMarkForProvider } from "@/lib/providerMark"
import { FOCUS_RING } from "@/lib/focusRing"
import { addTab, createTerminal, useDux } from "@/lib/store"
import { cn } from "@/lib/utils"
import type { SessionView } from "@/lib/types"

// Desktop pane-header trigger for StackNewDialog; disabled while another device drives the row.
export function NewTabButton({ session }: { session: SessionView }) {
  const [adding, setAdding] = useState(false)
  const block = useAgentChangeBlock(session)
  const device = useRowDriverLabel({ sessionId: session.id })
  // Kept mounted while disabled so an open dialog closes if ownership changes.
  const dialog = (
    <StackNewDialog session={session} open={adding} onClose={() => setAdding(false)} />
  )
  return (
    <>
      <ExplainedWhenDisabled
        disabled={block !== null}
        hint={block === null ? "New agent tab or terminal" : addToAgentBlockHint(block, device)}
        className="rounded-lg"
      >
        <HeaderButton
          icon={<Plus />}
          label="New tab…"
          disabled={block !== null}
          onClick={() => setAdding(true)}
        />
      </ExplainedWhenDisabled>
      {dialog}
    </>
  )
}

// Picker to add a default-provider agent tab or a dock terminal to an agent.
export function StackNewDialog({
  session,
  open,
  onClose,
}: {
  session: SessionView
  open: boolean
  onClose: () => void
}) {
  const { spine, bootstrap, createTabInFlight } = useDux()
  // Holds header folding until close finishes so the trigger does not vanish mid-flow.
  const settleFold = useFoldHold(open)
  // The take-over card coming up closes the dialog for good; a device still
  // waiting to hear who drives keeps it open with its rows disabled.
  const block = useAgentChangeBlock(session)
  const device = useRowDriverLabel({ sessionId: session.id })
  const changesBlocked = block !== null
  const underCard = block === "other" || block === "nobody"
  const provider = defaultProviderForSession(spine, session)
  const configured = bootstrap?.provider_drop_paste
  const mark = providerMarkForProvider(configured, provider)
  const place = workspacePlace(session.workspace)
  const cap = bootstrap?.agent_tabs_max ?? DEFAULT_AGENT_TABS_MAX
  // Held while the close animates: the tab a press adds is in flight by then.
  const tabDisabled = useHeldWhileClosed(
    open,
    changesBlocked || session.tabs.length >= cap || createTabInFlight.includes(session.id),
  )
  const run = (act: () => void) => {
    onClose()
    act()
  }
  return (
    <Modal
      kind="picker"
      open={open}
      vanished={open && underCard}
      onClose={() => onClose()}
      onClosed={settleFold}
      size="md"
      title="Add to this agent"
      description={
        block !== null
          ? addToAgentBlockHint(block, device)
          : `Another tab works in the same ${place}; a terminal opens in its dock.`
      }
    >
      <div className="flex flex-col gap-0.5">
        <NewRow
          icon={<ProviderIcon mark={mark} />}
          title="New agent tab"
          excerpt={
            <>
              Starts <InlineCode>{provider}</InlineCode>{" "}
              <ProviderWarningIcon provider={provider} within /> beside this agent's other tabs.
            </>
          }
          warnFor={provider}
          disabled={tabDisabled}
          onActivate={() => run(() => addTab(session.id))}
        />
        <NewRow
          icon={<SquareTerminal />}
          title="New terminal tab"
          excerpt={`Opens a shell in this agent's ${place}, in its dock.`}
          disabled={changesBlocked}
          onActivate={() => run(() => createTerminal(session.id))}
        />
      </div>
    </Modal>
  )
}

function NewRow({
  icon,
  title,
  excerpt,
  warnFor,
  disabled = false,
  onActivate,
}: {
  icon: ReactNode
  title: string
  excerpt: ReactNode
  /** The provider the row starts, whose warning a keyboard on the row reads. */
  warnFor?: string
  disabled?: boolean
  onActivate: () => void
}) {
  const row = (
    <button
      type="button"
      disabled={disabled}
      onClick={onActivate}
      className={cn(
        "flex min-h-14 w-full items-center gap-3 rounded-lg border border-transparent px-2.5 py-2 text-left transition-colors hover:bg-accent focus-visible:bg-accent disabled:pointer-events-none disabled:opacity-50 motion-reduce:transition-none",
        FOCUS_RING,
      )}
    >
      <IconTile size="md" use="action">
        {icon}
      </IconTile>
      <span className="flex min-w-0 flex-1 flex-col gap-0.5">
        <span className="text-sm font-medium">{title}</span>
        <span className="text-[12.5px] leading-snug text-muted-foreground">{excerpt}</span>
      </span>
    </button>
  )
  return warnFor === undefined ? row : <ProviderRowTip provider={warnFor}>{row}</ProviderRowTip>
}
