import { useRef, useState } from "react"

import { Modal, useHeldWhileClosed, useModalLifetime } from "@/components/modal"
import { FormGroup } from "@/components/ui/form-group"
import { InlineCode } from "@/components/ui/inline-code"
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { Textarea } from "@/components/ui/textarea"
import { envEdit, envLeftOutNote, envToText, type EnvEdit } from "@/lib/env"
import { chip, prose } from "@/lib/prose"
import { closeProjectSettings, updateProjectSettings, useDux } from "@/lib/store"
import type { PatchProjectBody } from "@/lib/projectsApi"
import type { ProjectView } from "@/lib/types"

export function ProjectSettingsDialog() {
  const { projectSettingsTarget } = useDux()
  const open = projectSettingsTarget !== null
  const life = useModalLifetime(open)
  // Keyed by the open, so every control starts from the project's settings.
  return life.mounted ? (
    <ProjectSettingsForm key={life.epoch} open={open} onClosed={life.onClosed} />
  ) : null
}

interface Draft {
  provider: string
  autoReopen: string
  startup: string
  env: EnvEdit
}

// Tri-state PATCH body: omit unchanged fields; send `null` to clear a scalar
// back to the inherited default.
function settingsPatch(project: ProjectView, draft: Draft): PatchProjectBody {
  const patch: PatchProjectBody = {}

  const newProvider = draft.provider === "" ? null : draft.provider
  if (newProvider !== (project.explicit_default_provider ?? null)) {
    patch.provider = newProvider
  }

  const newAutoReopen =
    draft.autoReopen === "inherit" ? null : draft.autoReopen === "on" ? true : false
  if (newAutoReopen !== (project.auto_reopen_agents ?? null)) {
    patch.auto_reopen_agents = newAutoReopen
  }

  const newStartup = draft.startup.trim() === "" ? null : draft.startup
  if (newStartup !== (project.startup_command ?? null)) {
    patch.startup_command = newStartup
  }

  if (draft.env.changed > 0) {
    patch.env = draft.env.changes
  }
  return patch
}

function ProjectSettingsForm({ open, onClosed }: { open: boolean; onClosed: () => void }) {
  const { spine, bootstrap, projectSettingsTarget } = useDux()
  // The project this open is about, kept while the close animates.
  const [targetId] = useState(projectSettingsTarget)
  // The project as it was when the close began, kept while the close animates,
  // so the settings a save just applied do not read as unchanged.
  const project = useHeldWhileClosed(
    open,
    spine?.projects.find((p) => p.id === targetId),
  )
  const providers = bootstrap?.available_providers ?? []
  // "" means "inherit the global default provider".
  const [provider, setProvider] = useState<string>(
    () => project?.explicit_default_provider ?? "",
  )
  const [autoReopen, setAutoReopen] = useState<string>(() =>
    project?.auto_reopen_agents == null
      ? "inherit"
      : project.auto_reopen_agents
        ? "on"
        : "off",
  )
  const [startup, setStartup] = useState(() => project?.startup_command ?? "")
  // The variables as the form opened on them: Save sends only what the text
  // changes against these, so one set elsewhere meanwhile is left alone.
  const [openedTable] = useState(() => project?.env ?? {})
  const [openedEnv] = useState(() => envToText(openedTable))
  const [envText, setEnvText] = useState(openedEnv)
  const [savingNow, setSaving] = useState(false)
  const saving = useHeldWhileClosed(open, savingNow)
  // Set by Close while saving: the save's answer is then the store's notice
  // alone, and closes nothing.
  const left = useRef(false)
  const env = envEdit(openedTable, openedEnv, envText)
  const patch =
    project === undefined ? {} : settingsPatch(project, { provider, autoReopen, startup, env })
  const changes = Object.keys(patch).filter((field) => field !== "env").length + env.edits
  const leftOutNote = envLeftOutNote(env.leftOut)

  async function handleSave() {
    if (project === undefined || Object.keys(patch).length === 0 || saving) return
    setSaving(true)
    try {
      // The PATCH is not atomic across its fields, so a rejection (toasted)
      // keeps the dialog open over what may be a partly applied change.
      if ((await updateProjectSettings(project.id, patch)) && !left.current) closeProjectSettings()
    } finally {
      setSaving(false)
    }
  }

  function leaveWhileSaving() {
    left.current = true
    closeProjectSettings()
  }

  const projectName = project?.name ?? ""
  return (
    <Modal
      kind="form"
      open={open}
      vanished={open && project === undefined}
      onClose={closeProjectSettings}
      onClosed={onClosed}
      busy={saving}
      leaveWhileBusy={leaveWhileSaving}
      size="lg"
      title={
        <>
          Project settings: <InlineCode>{projectName}</InlineCode>
        </>
      }
      description="Per-project overrides. Leave a field on the inherited default to fall back to the global configuration."
      submit={{
        label: "Save",
        tone: "primary",
        onSelect: () => void handleSave(),
        busy: saving,
        disabledReason: Object.keys(patch).length === 0 ? "Nothing to save yet: no setting has changed." : null,
      }}
      unsavedEdits={{
        changes,
        holder: "The project settings have",
        leaves: prose`the settings of project ${chip(projectName)}`,
      }}
    >
      <div className="grid gap-4">
        <FormGroup layout="stacked" control="single" label="Default provider">
          {(field) => (
            <Select
              value={provider}
              onValueChange={(value) => setProvider(value ?? "")}
            >
              <SelectTrigger {...field} className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="">Inherit global default</SelectItem>
                {providers.map((p) => (
                  <SelectItem key={p} value={p}>
                    {p}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          )}
        </FormGroup>

        <FormGroup layout="stacked" control="single" label="Auto-reopen agents">
          {(field) => (
            <Select
              value={autoReopen}
              onValueChange={(value) => setAutoReopen(value ?? "inherit")}
            >
              <SelectTrigger {...field} className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="inherit">Inherit global default</SelectItem>
                <SelectItem value="on">On</SelectItem>
                <SelectItem value="off">Off</SelectItem>
              </SelectContent>
            </Select>
          )}
        </FormGroup>

        <FormGroup layout="stacked" control="single" label="Startup command">
          {(field) => (
            <Textarea
              {...field}
              value={startup}
              onChange={(e) => setStartup(e.target.value)}
              placeholder="npm run dev"
              className="min-h-16 font-mono"
            />
          )}
        </FormGroup>

        <FormGroup layout="stacked" control="single" label="Environment" notes={[{ words: leftOutNote }]}>
          {(field) => (
            <Textarea
              {...field}
              value={envText}
              onChange={(e) => setEnvText(e.target.value)}
              placeholder="KEY=VALUE"
              className="min-h-32 font-mono"
            />
          )}
        </FormGroup>
      </div>
    </Modal>
  )
}
