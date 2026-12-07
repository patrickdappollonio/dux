import { useEffect, useRef, useState } from "react"

import { Modal, useHeldWhileClosed, useModalLifetime } from "@/components/modal"
import { ProjectSaveNotice } from "@/components/ProjectSaveNotice"
import { InlineCode } from "@/components/ui/inline-code"
import { FormGroup } from "@/components/ui/form-group"
import { Textarea } from "@/components/ui/textarea"
import { useIsMobile } from "@/hooks/use-mobile"
import { envEdit, envLeftOutNote, envToText } from "@/lib/env"
import { notifyError, notifyWarning } from "@/lib/notify"
import { chip, type Prose, prose } from "@/lib/prose"
import { closeAgentEnv, updateProjectSettings, useDux } from "@/lib/store"
import { sessionLabel, workspaceProjectId } from "@/lib/agentWorkspace"

export function AgentEnvDialog() {
  const { agentEnvTarget } = useDux()
  const open = agentEnvTarget !== null
  const life = useModalLifetime(open)
  // Keyed by the open, so the text starts from the project's env each time.
  return life.mounted ? (
    <AgentEnvForm key={life.epoch} open={open} onClosed={life.onClosed} />
  ) : null
}

function AgentEnvForm({ open, onClosed }: { open: boolean; onClosed: () => void }) {
  const { spine, agentEnvTarget } = useDux()
  // The agent this open is about, kept while the close animates.
  const [targetId] = useState(agentEnvTarget)
  // Freeze session and project during close animation so a just-applied save
  // does not flicker as unchanged before unmount.
  const session = useHeldWhileClosed(
    open,
    spine?.sessions.find((s) => s.id === targetId),
  )
  const project = useHeldWhileClosed(
    open,
    spine?.projects.find(
      (p) => session !== undefined && p.id === workspaceProjectId(session.workspace),
    ),
  )
  // The variables as the form opened on them: Save sends only what the text
  // changes against these, so one set elsewhere meanwhile is left alone.
  const [openedTable] = useState(() => project?.env ?? {})
  const [opened] = useState(() => envToText(openedTable))
  const [text, setText] = useState(opened)
  const [savingNow, setSaving] = useState(false)
  const saving = useHeldWhileClosed(open, savingNow)
  // dux's sentence for a save it stopped, shown in the form; cleared by the
  // next save.
  const [stop, setStop] = useState<{
    tone: "error" | "warning"
    said: string | Prose
  } | null>(null)
  // Set by Close while saving: the save's answer is then the store's notice
  // alone, and closes nothing.
  const left = useRef(false)
  // The form as it stands now, so an answer that lands after its close or
  // after the agent or project vanished is told in a notice instead.
  const live = useRef({ open, session, project })
  useEffect(() => {
    live.current = { open, session, project }
  }, [open, session, project])
  const edit = envEdit(openedTable, opened, text)
  const leftOutNote = envLeftOutNote(edit.leftOut)
  const phone = useIsMobile()

  async function handleSave() {
    if (project === undefined || edit.changed === 0 || saving) return
    setSaving(true)
    setStop(null)
    try {
      const result = await updateProjectSettings(
        project.id,
        { env: edit.changes },
        "environment",
      )
      if (result.kind === "saved" || result.kind === "still-writing") {
        if (!left.current) closeAgentEnv()
        return
      }
      if (result.kind === "stopped") {
        const now = live.current
        if (left.current || !now.open || now.session === undefined || now.project === undefined) {
          if (result.tone === "error") {
            notifyError(result.said, { sticky: result.sticky })
          } else {
            notifyWarning(result.said, { sticky: result.sticky })
          }
          return
        }
        setStop({ tone: result.tone, said: result.said })
      }
    } finally {
      setSaving(false)
    }
  }

  function leaveWhileSaving() {
    left.current = true
    closeAgentEnv()
  }

  const projectName = project?.name ?? ""
  return (
    <Modal
      kind="form"
      open={open}
      vanished={open && (session === undefined || project === undefined)}
      onClose={closeAgentEnv}
      onClosed={onClosed}
      title={
        <>
          Environment: <InlineCode>{session ? sessionLabel(session) : ""}</InlineCode>
        </>
      }
      description={
        <>
          KEY=VALUE per line, applied to every agent and terminal in project{" "}
          <InlineCode>{projectName}</InlineCode> (layered over the global env). This applies
          to the whole project, not just this agent.
        </>
      }
      busy={saving}
      leaveWhileBusy={leaveWhileSaving}
      submit={{
        label: "Save",
        tone: "primary",
        onSelect: () => void handleSave(),
        busy: saving,
        disabledReason: edit.changed === 0 ? "Nothing to save yet: no variable has changed." : null,
      }}
      unsavedEdits={{
        changes: edit.edits,
        holder: "The environment has",
        leaves: prose`the environment of project ${chip(projectName)}`,
      }}
    >
      <FormGroup
        layout="stacked"
        height={phone ? "fill" : "content"}
        control="single"
        spokenName="Environment variables"
        notes={[{ words: leftOutNote }]}
      >
        {(field) => (
          <Textarea
            {...field}
            value={text}
            onChange={(e) => setText(e.target.value)}
            placeholder="KEY=VALUE"
            className="min-h-48 font-mono max-md:flex-1"
          />
        )}
      </FormGroup>
      {stop === null ? null : <ProjectSaveNotice tone={stop.tone} said={stop.said} />}
    </Modal>
  )
}
