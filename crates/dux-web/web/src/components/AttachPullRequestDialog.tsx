import { useId } from "react"

import { ConfirmRefusal } from "@/components/ConfirmRefusal"
import { Modal, useHeldWhileClosed } from "@/components/modal"
import { InlineCode } from "@/components/ui/inline-code"
import { FormGroup, HelpLine } from "@/components/ui/form-group"
import { Input } from "@/components/ui/input"
import { useConfirmWait } from "@/hooks/use-confirm-wait"
import { sessionLabel, workspaceProjectId } from "@/lib/agentWorkspace"
import { formatRegularCount } from "@/lib/formatRegularCount"
import { sessionPrs } from "@/lib/pr"
import {
  attachPullRequest,
  closeAttachPullRequest,
  setAttachPullRequestDraft,
  useDux,
} from "@/lib/store"

export function AttachPullRequestDialog() {
  const live = useDux()
  const open = live.attachPullRequestTarget !== null
  const attachPullRequestTarget = useHeldWhileClosed(open, live.attachPullRequestTarget)
  const attachPullRequestDraft = useHeldWhileClosed(open, live.attachPullRequestDraft)
  const spine = useHeldWhileClosed(open, live.spine)
  const session = spine?.sessions.find((s) => s.id === attachPullRequestTarget)

  const name = session ? sessionLabel(session) : ""
  // A project agent resolves a bare number against its project's repository.
  const hasOwnRepo = session ? workspaceProjectId(session.workspace) !== null : true
  const countId = useId()
  const count = session ? sessionPrs(session).length : 0
  const empty = attachPullRequestDraft.trim() === ""
  const { pending, refusal, confirm } = useConfirmWait(
    open,
    attachPullRequestTarget,
    attachPullRequestDraft,
  )

  async function handleSubmit() {
    const sessionId = attachPullRequestTarget
    if (empty || pending || sessionId === null) return
    const pr = attachPullRequestDraft.trim()
    if (await confirm(() => attachPullRequest(sessionId, pr))) closeAttachPullRequest()
  }

  return (
    <Modal
      kind="form"
      open={open}
      vanished={open && session === undefined}
      onClose={closeAttachPullRequest}
      title="Attach pull request"
      description={
        hasOwnRepo ? (
          <>
            Adds a GitHub pull request to <InlineCode>{name}</InlineCode>, beside the ones found
            on its branches. Autodetection keeps running.
          </>
        ) : (
          <>
            Adds a GitHub pull request to <InlineCode>{name}</InlineCode>. Name it by its link
            or as <InlineCode>owner/repo#123</InlineCode>.
          </>
        )
      }
      submit={{
        label: "Attach",
        tone: "primary",
        onSelect: () => void handleSubmit(),
        busy: pending,
        disabledReason: empty ? "Enter the pull request first." : null,
      }}
    >
      <HelpLine id={countId}>
        <InlineCode>{name}</InlineCode>{" "}
        {count === 0
          ? "has no pull requests yet."
          : `has ${formatRegularCount(count, "pull request")} now.`}
        {hasOwnRepo ? " One from another repository works too." : null}
      </HelpLine>
      <FormGroup
        layout="stacked"
        control="single"
        spokenName={
          hasOwnRepo ? "Pull request URL or number" : "Pull request URL or repository and number"
        }
        describedBy={countId}
      >
        {(field) => (
          <Input
            {...field}
            value={attachPullRequestDraft}
            onChange={(e) => setAttachPullRequestDraft(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault()
                void handleSubmit()
              }
            }}
            placeholder={hasOwnRepo ? "PR URL, #123, or 123" : "PR URL or owner/repo#123"}
            disabled={pending}
          />
        )}
      </FormGroup>
      <ConfirmRefusal refusal={refusal} />
    </Modal>
  )
}
