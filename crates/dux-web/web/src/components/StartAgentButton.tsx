import { ActionButton } from "@/components/ui/action-button"
import {
  agentChangeBlockReason,
  useRowDriverLabel,
  startAgentBlockHint,
  useAgentChangeBlockById,
} from "@/hooks/use-agent-active-elsewhere"
import { usePendingPress } from "@/hooks/use-pending-press"

/** Where a Start sits, which sets its size and how it reaches a finger.
 * - `card`: the not-running card's own action, 40px under a finger.
 * - `band`: the stopped agent's band, 28px with its press area overhanging to
 *   40px; above and below it lies only the band's own padding, clear of the
 *   dock divider. */
export type StartPlace = "card" | "band"

const PLACE = {
  card: { size: "md", touch: "grow" },
  band: { size: "sm", touch: "overhang" },
} as const

/** Start button for a stopped agent or tab; disables with a `"hint"` or `"full"`
 * reason while another device drives the row, and loads until the promise
 * `onStart` returns settles, for as long as it shows the tab `tabId`. */
export function StartAgentButton({
  sessionId,
  tabId,
  onStart,
  reason = "full",
  place,
  label,
  look = "primary",
  children,
}: {
  sessionId: string
  /** The tab a press starts. */
  tabId: string
  onStart: () => Promise<unknown> | void
  reason?: "full" | "hint"
  place: StartPlace
  /** The accessible name, when the visible words alone would match another
   * Start on screen that starts something else. */
  label?: string
  /** Filled for the surface's main action, outlined for a second one beside it. */
  look?: "primary" | "standard"
  children: string
}) {
  const block = useAgentChangeBlockById(sessionId)
  const device = useRowDriverLabel({ sessionId })
  const { pending, press } = usePendingPress(`${sessionId}/${tabId}`)
  // A second action beside the main one is disabled with it and leaves the
  // reason to the main one, so the reason shows once.
  const says = look === "primary"
  const why =
    block === null
      ? null
      : reason === "hint"
        ? startAgentBlockHint(block)
        : agentChangeBlockReason(block, device)
  return (
    <>
      {says && why !== null && reason === "hint" ? (
        <span className="shrink-0 text-xs text-muted-foreground">{why}</span>
      ) : null}
      {/* Filled when starting the agent is the surface's main action. */}
      <ActionButton
        purpose={look}
        size={PLACE[place].size}
        touch={PLACE[place].touch}
        aria-label={label}
        disabled={why !== null}
        loading={pending}
        onClick={() => press(onStart)}
      >
        {children}
      </ActionButton>
      {says && why !== null && reason === "full" ? (
        // On its own line, last, whatever follows the button in a wrapping row of actions.
        <div className="order-last w-full">
          <p data-slot="start-reason" className="mx-auto max-w-md text-xs text-muted-foreground">
            {why}
          </p>
        </div>
      ) : null}
    </>
  )
}
