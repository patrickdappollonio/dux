import { SearchX } from "lucide-react"

import { Button } from "@/components/ui/button"
import { EmptyState } from "@/components/ui/empty"
import { InlineCode } from "@/components/ui/inline-code"
import { navigateUp } from "@/lib/store"

export function AgentNotFound({ sessionId }: { sessionId: string }) {
  return (
    <EmptyState
      size="page"
      icon={<SearchX />}
      title="Agent not found"
      description={
        <>
          This link points at an agent that is no longer in this workspace,
          probably because it was deleted. Its id was{" "}
          <InlineCode>{sessionId}</InlineCode>
          .
        </>
      }
      actions={
        <Button
          variant="outline"
          className="max-md:min-h-10 pointer-coarse:min-h-10"
          onClick={() => navigateUp()}
        >
          Back to agents
        </Button>
      }
    />
  )
}
