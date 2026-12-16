import { Modal, useHeldWhileClosed } from "@/components/modal"
import { InlineCode } from "@/components/ui/inline-code"
import { tabLabels } from "@/lib/agentTabs"
import { sessionLabel } from "@/lib/agentWorkspace"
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
    const labels = tabLabels(session.tabs)
    const running = session.tabs
      .map((tab, index) => ({ tab, label: labels[index] ?? tab.provider }))
      .filter(({ tab }) => tab.has_live_process)
    body =
      running.length === 0 ? (
        <p className="text-sm">
          No tab of this agent is running, so nothing is held back right now.
          Start a tab to see what dux left out of its environment.
        </p>
      ) : (
        <div className="flex flex-col gap-4 text-sm">
          {running.map(({ tab, label }) => {
            const held = tab.held_back_variables ?? []
            return (
              <section key={tab.id} className="flex flex-col gap-1.5">
                <h3 className="font-medium">{label}</h3>
                {held.length === 0 ? (
                  <p className="text-muted-foreground">Nothing was held back.</p>
                ) : (
                  <ul className="flex flex-wrap gap-1.5">
                    {held.map((name) => (
                      <li key={name}>
                        <InlineCode>{name}</InlineCode>
                      </li>
                    ))}
                  </ul>
                )}
              </section>
            )
          })}
          <p className="text-muted-foreground">
            To pass one on, list its name in <InlineCode>passthrough</InlineCode>{" "}
            under <InlineCode>[agent_environment]</InlineCode> in config.toml,
            then reopen the tab.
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
