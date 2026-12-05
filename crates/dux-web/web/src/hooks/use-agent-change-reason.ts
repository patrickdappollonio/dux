import { useMenuReason, type MenuReasonHandle } from "@/hooks/use-menu-reason"
import {
  agentChangeBlockReason,
  useAgentChangeBlock,
  useRowDriverLabel,
} from "@/hooks/use-agent-active-elsewhere"
import type { SessionView } from "@/lib/types"

/** Returns a menu reason handle explaining why the agent cannot be modified, or empty if allowed. */
export function useAgentChangeReason(session: SessionView | null): MenuReasonHandle {
  const block = useAgentChangeBlock(session)
  const device = useRowDriverLabel(session === null ? null : { sessionId: session.id })
  return useMenuReason(
    block === null || session === null ? null : agentChangeBlockReason(block, device),
  )
}
