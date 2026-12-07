import { useEffect, useRef, useState } from "react"

import { Modal, useHeldWhileClosed, useModalLifetime } from "@/components/modal"
import { ProjectSaveNotice } from "@/components/ProjectSaveNotice"
import { InlineCode } from "@/components/ui/inline-code"
import { FormGroup } from "@/components/ui/form-group"
import { Textarea } from "@/components/ui/textarea"
import { notifyError, notifyWarning } from "@/lib/notify"
import { chip, type Prose, prose } from "@/lib/prose"
import {
  closeAgentStartupCommand,
  updateProjectSettings,
  useDux,
} from "@/lib/store"
import { sessionLabel, workspaceProjectId } from "@/lib/agentWorkspace"

export function AgentStartupCommandDialog() {
  const { agentStartupCommandTarget } = useDux()
  const open = agentStartupCommandTarget !== null
  const life = useModalLifetime(open)
  // Keyed by the open, so the text starts from the project's command each time.
  return life.mounted ? (
    <AgentStartupCommandForm key={life.epoch} open={open} onClosed={life.onClosed} />
  ) : null
}

function AgentStartupCommandForm({ open, onClosed }: { open: boolean; onClosed: () => void }) {
  const { spine, agentStartupCommandTarget } = useDux()
  // The agent this open is about, kept while the close animates.
  const [targetId] = useState(agentStartupCommandTarget)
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
  const [startup, setStartup] = useState(() => project?.startup_command ?? "")
  const next = startup.trim() === "" ? null : startup
  const changed = project !== undefined && next !== (project.startup_command ?? null)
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

  async function handleSave() {
    if (project === undefined || !changed || saving) return
    setSaving(true)
    setStop(null)
    try {
      const result = await updateProjectSettings(
        project.id,
        { startup_command: next },
        "startup command",
      )
      if (result.kind === "saved" || result.kind === "still-writing") {
        if (!left.current) closeAgentStartupCommand()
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
    closeAgentStartupCommand()
  }

  const projectName = project?.name ?? ""
  return (
    <Modal
      kind="form"
      open={open}
      vanished={open && (session === undefined || project === undefined)}
      onClose={closeAgentStartupCommand}
      onClosed={onClosed}
      title={
        <>
          Startup command: <InlineCode>{session ? sessionLabel(session) : ""}</InlineCode>
        </>
      }
      description={
        <>
          Runs after each agent or terminal launches in project{" "}
          <InlineCode>{projectName}</InlineCode>. This applies to every agent in the project,
          not just this one. Leave empty to clear it.
        </>
      }
      busy={saving}
      leaveWhileBusy={leaveWhileSaving}
      submit={{
        label: "Save",
        tone: "primary",
        onSelect: () => void handleSave(),
        busy: saving,
        disabledReason: changed ? null : "Nothing to save yet: the startup command has not changed.",
      }}
      unsavedEdits={{
        changes: changed ? 1 : 0,
        holder: "The startup command has",
        leaves: prose`the startup command of project ${chip(projectName)}`,
      }}
    >
      <FormGroup layout="stacked" control="single" spokenName="Startup command">
        {(field) => (
          <Textarea
            {...field}
            value={startup}
            onChange={(e) => setStartup(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) {
                e.preventDefault()
                void handleSave()
              }
            }}
            placeholder="npm run dev"
            className="min-h-16 font-mono"
          />
        )}
      </FormGroup>
      {stop === null ? null : <ProjectSaveNotice tone={stop.tone} said={stop.said} />}
    </Modal>
  )
}
