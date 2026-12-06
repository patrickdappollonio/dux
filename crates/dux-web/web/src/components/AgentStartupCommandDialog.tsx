import { useRef, useState } from "react"

import { Modal, useHeldWhileClosed, useModalLifetime } from "@/components/modal"
import { InlineCode } from "@/components/ui/inline-code"
import { FormGroup } from "@/components/ui/form-group"
import { Textarea } from "@/components/ui/textarea"
import { chip, prose } from "@/lib/prose"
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
  // Set by Close while saving: the save's answer is then the store's notice
  // alone, and closes nothing.
  const left = useRef(false)

  async function handleSave() {
    if (project === undefined || !changed || saving) return
    setSaving(true)
    try {
      const saved = await updateProjectSettings(
        project.id,
        { startup_command: next },
        "startup command",
      )
      if (saved && !left.current) closeAgentStartupCommand()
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
    </Modal>
  )
}
