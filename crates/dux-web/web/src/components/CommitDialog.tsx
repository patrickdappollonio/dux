import { useId, useState } from "react"
import { TriangleAlert } from "lucide-react"
import { ConfirmRefusal } from "@/components/ConfirmRefusal"
import { ErrorLine } from "@/components/ErrorLine"
import { Notice } from "@/components/Notice"
import { ReplyError, errorNotice } from "@/lib/jsonRequest"
import { notifyError, notifySuccess, notifyWarning, type Notice as NoticeText } from "@/lib/notify"
import { renderProse } from "@/lib/prose"
import { git } from "@/lib/git"
import { Modal, useHeldWhileClosed } from "@/components/modal"
import { FormGroup, HelpLine } from "@/components/ui/form-group"
import { Textarea } from "@/components/ui/textarea"
import {
  agentChangeBlockReason,
  useRowDriverLabel,
  useAgentChangeBlockById,
} from "@/hooks/use-agent-active-elsewhere"
import { closeCommit, commitLanded, getSnapshot, setCommitDraft, useDux } from "@/lib/store"

type CommitFailureTone = "field" | "try-again" | "refusal" | "log"

interface CommitFailure {
  tone: CommitFailureTone
  message: NoticeText
}

function renderNotice(notice: NoticeText) {
  return typeof notice === "string" ? notice : renderProse(notice)
}

function classifyCommitError(err: unknown): CommitFailure & { gone?: boolean } {
  const message = errorNotice(err, "Could not commit the staged changes. Try again.")
  if (err instanceof ReplyError) {
    if (err.reason === "unknown" && err.subject === "session") {
      return { gone: true, tone: "refusal", message }
    }
    if (err.reason === "invalid" && err.field === "message") {
      return { tone: "field", message }
    }
    if (err.kind === "try-again" || err.reason === "in-the-way") {
      return { tone: "try-again", message }
    }
    if (err.kind === "failed") {
      return { tone: "log", message }
    }
  }
  return { tone: "refusal", message }
}

export function CommitDialog() {
  const { commitTarget: openTarget, commitDraft, spine } = useDux()
  const isOpen = openTarget !== null
  const commitTarget = useHeldWhileClosed(isOpen, openTarget)
  const [committing, setCommitting] = useState(false)
  const [failure, setFailure] = useState<CommitFailure | null>(null)
  const [opened, setOpened] = useState({ isOpen, target: openTarget })
  if (opened.isOpen !== isOpen || opened.target !== openTarget) {
    setOpened({ isOpen, target: openTarget })
    setFailure(null)
  }
  const reasonId = useId()
  const block = useAgentChangeBlockById(commitTarget ?? "")
  const device = useRowDriverLabel(commitTarget === null ? null : { sessionId: commitTarget })
  const reason =
    commitTarget !== null && block !== null ? agentChangeBlockReason(block, device) : null
  const blocked = reason !== null
  const vanished =
    isOpen && spine !== null && !spine.sessions.some((s) => s.id === openTarget)

  async function handleCommit() {
    if (!isOpen || !commitTarget || !commitDraft.trim() || committing || blocked) return
    const sentFrom = { target: commitTarget, draft: commitDraft }
    setCommitting(true)
    setFailure(null)
    try {
      await git.commit(sentFrom.target, sentFrom.draft.trim())
      // Read state before commitLanded clears it so we only toast when the user moved on.
      const now = getSnapshot()
      const stillOpen = now.commitTarget === sentFrom.target && now.commitDraft === sentFrom.draft
      commitLanded(sentFrom.target, sentFrom.draft)
      if (!stillOpen) {
        notifySuccess(
          now.commitTarget === null
            ? "The commit landed."
            : "The earlier commit landed. The message you are writing now was left as it is.",
        )
      }
    } catch (err) {
      const now = getSnapshot()
      const stillHere = now.commitTarget === sentFrom.target
      const classified = classifyCommitError(err)
      if (classified.gone) {
        if (stillHere) closeCommit()
        notifyWarning(classified.message)
      } else if (stillHere) {
        setFailure({ tone: classified.tone, message: classified.message })
      } else if (classified.tone === "try-again") {
        notifyWarning(classified.message)
      } else {
        notifyError(classified.message)
      }
    } finally {
      setCommitting(false)
    }
  }

  return (
    <Modal
      kind="form"
      open={isOpen}
      vanished={vanished}
      onClose={() => closeCommit()}
      title="Commit changes"
      submit={{
        label: "Commit",
        tone: "primary",
        onSelect: () => void handleCommit(),
        busy: committing,
        disabledReason: reason ?? (commitDraft.trim() ? null : "Write a commit message first."),
      }}
    >
      <FormGroup
        layout="stacked"
        control="single"
        spokenName="Commit message"
        describedBy={blocked ? reasonId : undefined}
        error={failure?.tone === "field" ? renderNotice(failure.message) : undefined}
        errorAnnounce="alert"
      >
        {(field) => (
          <Textarea
            {...field}
            placeholder="Commit message…"
            value={commitDraft}
            onChange={(e) => {
              if (failure?.tone === "field") setFailure(null)
              setCommitDraft(e.target.value)
            }}
            className="min-h-24 resize-none"
            readOnly={blocked}
            onKeyDown={(e) => {
              if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
                e.preventDefault()
                void handleCommit()
              }
            }}
          />
        )}
      </FormGroup>
      {blocked ? <HelpLine id={reasonId}>{reason}</HelpLine> : null}
      {failure?.tone === "try-again" ? (
        <Notice
          shape="box"
          tone="warning"
          icon={TriangleAlert}
          title="Try again in a moment"
          announce="alert"
        >
          {renderNotice(failure.message)}
        </Notice>
      ) : null}
      {failure?.tone === "log" ? (
        <ErrorLine shape="log">{renderNotice(failure.message)}</ErrorLine>
      ) : null}
      {failure?.tone === "refusal" ? <ConfirmRefusal refusal={failure.message} /> : null}
    </Modal>
  )
}
