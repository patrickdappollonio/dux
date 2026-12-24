import { Modal, useHeldWhileClosed } from "@/components/modal"
import { tabProseLabel } from "@/lib/agentTabs"
import { sessionLabel } from "@/lib/agentWorkspace"
import {
  heldBackFromTabProse,
  heldBackNothingRunningProse,
  heldBackPassOneOnProse,
  renderProse,
} from "@/lib/prose"
import { closeHeldBackVariables, useDux } from "@/lib/store"
import type { SessionView } from "@/lib/types"

/** The names of the variables dux held back from each running tab of an agent;
 * a value is never sent, so none can be shown. */
export function HeldBackVariablesDialog() {
  const live = useDux()
  const open = live.heldBackTarget !== null
  const target = useHeldWhileClosed(open, live.heldBackTarget)
  const spine = useHeldWhileClosed(open, live.spine)

  let session: SessionView | undefined
  if (target && spine) {
    session = spine.sessions.find((s) => s.id === target)
  }

  let body: React.ReactNode = null
  if (session) {
    const tabs = session.tabs
    const running = tabs.filter((tab) => tab.has_live_process)
    body =
      running.length === 0 ? (
        <p className="text-sm">{renderProse(heldBackNothingRunningProse())}</p>
      ) : (
        <div className="flex flex-col gap-4 text-sm">
          {running.map((tab) => (
            <p key={tab.id}>
              {renderProse(
                heldBackFromTabProse(
                  tabProseLabel(tabs, tab.id, session.closing_tabs) ?? tab.provider,
                  tab.held_back_variables ?? [],
                ),
              )}
            </p>
          ))}
          <p className="text-muted-foreground">
            {renderProse(heldBackPassOneOnProse())}
          </p>
        </div>
      )
  }

  return (
    <Modal
      kind="report"
      open={open}
      vanished={open && session === undefined}
      onClose={closeHeldBackVariables}
      size="xl"
      title={
        session
          ? `Held-back variables: ${sessionLabel(session)}`
          : "Held-back variables"
      }
    >
      {body}
    </Modal>
  )
}
