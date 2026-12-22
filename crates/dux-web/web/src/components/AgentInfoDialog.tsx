import { TriangleAlert } from "lucide-react"

import { InfoRow } from "@/components/InfoRow"
import { SimpleTooltip } from "@/components/SimpleTooltip"
import { Modal, useHeldWhileClosed } from "@/components/modal"
import { InlineCode } from "@/components/ui/inline-code"
import { formatRegularCount } from "@/lib/formatRegularCount"
import { formatDisplayDate } from "@/lib/projectInfo"
import { prName, sessionPrs } from "@/lib/pr"
import { closeAgentInfo, useDux } from "@/lib/store"
import type { SessionView } from "@/lib/types"
import {
  type AgentWorkspaceWire,
  branchDriftOf,
  matchWorkspace,
  missingDirectoryInfoLine,
  sessionLabel,
  workspaceProjectId,
} from "@/lib/agentWorkspace"

function statusLabel(status: SessionView["status"]): string {
  return status.charAt(0).toUpperCase() + status.slice(1)
}

function MissingDirectoryLine({
  workspace,
}: {
  workspace: AgentWorkspaceWire
}) {
  const line = missingDirectoryInfoLine(workspace)
  if (line === null) return null
  return (
    <p className="flex items-center gap-1.5 text-xs text-dux-warning">
      <TriangleAlert className="size-3.5 shrink-0" />
      {line}
    </p>
  )
}

export function AgentInfoDialog() {
  const live = useDux()
  const open = live.agentInfoTarget !== null
  const agentInfoTarget = useHeldWhileClosed(open, live.agentInfoTarget)
  const spine = useHeldWhileClosed(open, live.spine)

  let session: SessionView | undefined
  if (agentInfoTarget && spine) {
    session = spine.sessions.find((s) => s.id === agentInfoTarget)
  }

  let body: React.ReactNode = null
  if (session) {
    const name = sessionLabel(session)
    const project = spine?.projects.find(
      (p) => p.id === workspaceProjectId(session.workspace),
    )
    const { drifted } = branchDriftOf(session.workspace)
    const tabCount = session.tabs.length
    const prs = sessionPrs(session)
    body = (
      <dl className="flex flex-col gap-3">
        <InfoRow label="Name">
          <InlineCode>{name}</InlineCode>
        </InfoRow>
        <InfoRow label="Provider">
          <InlineCode>{session.provider}</InlineCode>
        </InfoRow>
        {project?.name ? (
          <InfoRow label="Project">
            <InlineCode>{project.name}</InlineCode>
          </InfoRow>
        ) : null}
        {matchWorkspace(session.workspace, {
          managed: (workspace) => (
            <>
              <InfoRow label="Current branch">
                <InlineCode>{workspace.branch_name}</InlineCode>
              </InfoRow>
              <InfoRow label="Original branch">
                {workspace.initial_branch ? (
                  <SimpleTooltip content="The branch this agent was created on (immutable).">
                    <InlineCode>{workspace.initial_branch}</InlineCode>
                  </SimpleTooltip>
                ) : (
                  <span className="text-muted-foreground">Unknown</span>
                )}
              </InfoRow>
              <InfoRow label="Forked from">
                {workspace.source_branch ? (
                  <SimpleTooltip content="The leading branch this agent was forked from at creation.">
                    <InlineCode>{workspace.source_branch}</InlineCode>
                  </SimpleTooltip>
                ) : (
                  <span className="text-muted-foreground">Unknown</span>
                )}
              </InfoRow>
              {drifted ? (
                <p className="flex items-center gap-1.5 text-xs text-dux-warning">
                  <TriangleAlert className="size-3.5 shrink-0" />
                  The branch changed since creation.
                </p>
              ) : null}
              <InfoRow label="Worktree">
                <InlineCode>{workspace.worktree_path}</InlineCode>
              </InfoRow>
              <MissingDirectoryLine workspace={workspace} />
            </>
          ),
          folder: (workspace) => (
            <>
              <InfoRow label="Kind">Standalone agent</InfoRow>
              <InfoRow label="Folder">
                <SimpleTooltip
                  content={
                    workspace.created_by_dux === true
                      ? "The folder dux created for this agent. dux runs the provider here, never moves it, and deleting the agent can delete it too."
                      : "The folder you pointed this agent at. dux runs the provider here and never creates, moves or removes it."
                  }
                >
                  <InlineCode>{workspace.folder_label}</InlineCode>
                </SimpleTooltip>
              </InfoRow>
              <MissingDirectoryLine workspace={workspace} />
            </>
          ),
          external: (workspace) => (
            <>
              <InfoRow label="Current branch">
                <InlineCode>{workspace.branch_name}</InlineCode>
              </InfoRow>
              {drifted ? (
                <InfoRow label="Original branch">
                  <InlineCode>{workspace.initial_branch}</InlineCode>
                </InfoRow>
              ) : null}
              <InfoRow label="Worktree">
                <SimpleTooltip content="A worktree you made. dux runs the provider here and never removes it or its branch.">
                  <InlineCode>{workspace.worktree_label}</InlineCode>
                </SimpleTooltip>
              </InfoRow>
              <MissingDirectoryLine workspace={workspace} />
            </>
          ),
        })}
        <InfoRow label="Status">{statusLabel(session.status)}</InfoRow>
        <InfoRow label="Created">
          {formatDisplayDate(session.created_at)}
        </InfoRow>
        <InfoRow label="Updated">
          {formatDisplayDate(session.updated_at)}
        </InfoRow>
        <InfoRow label="Tabs">
          {formatRegularCount(tabCount, "tab")}
        </InfoRow>
        {prs.length > 0 ? (
          <InfoRow label={prs.length === 1 ? "Pull request" : "Pull requests"}>
            {prs.map((pr) => (
              <div key={pr.url}>
                <InlineCode>{prName(pr)}</InlineCode> ({pr.state}) {pr.title}
                {(pr.attached ?? pr.overridden) ? (
                  <span className="text-muted-foreground">
                    {" "}
                    (manually attached)
                  </span>
                ) : null}
              </div>
            ))}
          </InfoRow>
        ) : null}
      </dl>
    )
  }

  return (
    <Modal
      kind="report"
      open={open}
      vanished={open && session === undefined}
      onClose={closeAgentInfo}
      // Extra width so full worktree paths fit before wrapping.
      size="xl"
      title={session ? sessionLabel(session) : "Agent info"}
    >
      {body}
    </Modal>
  )
}
