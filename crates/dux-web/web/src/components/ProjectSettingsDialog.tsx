import { useEffect, useRef, useState } from "react"

import { Modal, useHeldWhileClosed, useModalLifetime } from "@/components/modal"
import { ProjectSaveNotice } from "@/components/ProjectSaveNotice"
import { ProviderName, ProviderRowTip, ProviderWarningIcon } from "@/components/ProviderWarningIcon"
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
import { notifyError, notifyWarning } from "@/lib/notify"
import { chip, type Prose, prose } from "@/lib/prose"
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

// What the form compares its draft against: the project's settings plus the
// fields a stopped save did write, so they do not read as changed and are not
// sent again.
interface Base {
  provider: string | null
  autoReopen: boolean | null
  startup: string | null
  env: Record<string, string>
}

function baseOf(project: ProjectView | undefined): Base {
  return {
    provider: project?.explicit_default_provider ?? null,
    autoReopen: project?.auto_reopen_agents ?? null,
    startup: project?.startup_command ?? null,
    env: project?.env ?? {},
  }
}

// Tri-state PATCH body: omit unchanged fields; send `null` to clear a scalar
// back to the inherited default.
function settingsPatch(base: Base, draft: Draft): PatchProjectBody {
  const patch: PatchProjectBody = {}

  const newProvider = draft.provider === "" ? null : draft.provider
  if (newProvider !== base.provider) {
    patch.provider = newProvider
  }

  const newAutoReopen =
    draft.autoReopen === "inherit" ? null : draft.autoReopen === "on" ? true : false
  if (newAutoReopen !== base.autoReopen) {
    patch.auto_reopen_agents = newAutoReopen
  }

  const newStartup = draft.startup.trim() === "" ? null : draft.startup
  if (newStartup !== base.startup) {
    patch.startup_command = newStartup
  }

  if (draft.env.changed > 0) {
    patch.env = draft.env.changes
  }
  return patch
}

/** The inherit choice: what the project follows, with the warning of the provider it
 * follows, since that is the command a new agent would start. */
function InheritedProviderName({ provider }: { provider: string }) {
  return (
    <span className="inline-flex min-w-0 items-center gap-1.5">
      Inherit global default
      <ProviderWarningIcon provider={provider} within />
    </span>
  )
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
  const globalDefault = bootstrap?.global_default_provider ?? "claude"
  // "" means "inherit the global default provider".
  const [base, setBase] = useState<Base>(() => baseOf(project))
  const [provider, setProvider] = useState<string>(() => base.provider ?? "")
  const [autoReopen, setAutoReopen] = useState<string>(() =>
    base.autoReopen == null ? "inherit" : base.autoReopen ? "on" : "off",
  )
  const [startup, setStartup] = useState(() => base.startup ?? "")
  // The variables as the form compares them, so a set elsewhere meanwhile is
  // left alone: Save sends only what the text changes against these.
  const [baseEnvText, setBaseEnvText] = useState(() => envToText(base.env))
  const [envText, setEnvText] = useState(baseEnvText)
  const [savingNow, setSaving] = useState(false)
  const saving = useHeldWhileClosed(open, savingNow)
  // Set by Close while saving: the save's answer is then the store's notice
  // alone, and closes nothing.
  const left = useRef(false)
  // The form as it stands now, so an answer that lands after its close or
  // after the project vanished is told in a notice instead of the form.
  const live = useRef({ open, project })
  useEffect(() => {
    live.current = { open, project }
  }, [open, project])
  // dux's sentence for a save it stopped, shown in the form; cleared by the
  // next save.
  const [stop, setStop] = useState<{
    tone: "error" | "warning"
    said: string | Prose
    field: string | null
  } | null>(null)
  const env = envEdit(base.env, baseEnvText, envText)
  const patch =
    project === undefined ? {} : settingsPatch(base, { provider, autoReopen, startup, env })
  const changes = Object.keys(patch).filter((field) => field !== "env").length + env.edits
  const leftOutNote = envLeftOutNote(env.leftOut)

  async function handleSave() {
    if (project === undefined || Object.keys(patch).length === 0 || saving) return
    setSaving(true)
    setStop(null)
    try {
      const result = await updateProjectSettings(project.id, patch)
      if (result.kind === "saved" || result.kind === "still-writing") {
        if (!left.current) closeProjectSettings()
        return
      }
      if (result.kind === "unchanged") return
      // The form is gone, either closed while saving or closed because its
      // project vanished: the sentence is the notice instead.
      const now = live.current
      if (left.current || !now.open || now.project === undefined) {
        if (result.tone === "error") {
          notifyError(result.said, { sticky: result.sticky })
        } else {
          notifyWarning(result.said, { sticky: result.sticky })
        }
        return
      }
      // The fields dux wrote become the new baseline; the ones it never tried
      // stay as typed, so the next Save sends only those.
      const wrote = new Set(result.done)
      setBase((old) => ({
        provider: wrote.has("provider")
          ? provider === ""
            ? null
            : provider
          : old.provider,
        autoReopen: wrote.has("auto_reopen_agents")
          ? autoReopen === "inherit"
            ? null
            : autoReopen === "on"
              ? true
              : false
          : old.autoReopen,
        startup: wrote.has("startup_command")
          ? startup.trim() === ""
            ? null
            : startup
          : old.startup,
        env: wrote.has("env") ? env.env : old.env,
      }))
      if (wrote.has("env")) setBaseEnvText(envText)
      setStop({ tone: result.tone, said: result.said, field: result.field })
    } finally {
      setSaving(false)
    }
  }

  function leaveWhileSaving() {
    left.current = true
    closeProjectSettings()
  }

  const projectName = project?.name ?? ""
  const stopNotice =
    stop === null ? null : <ProjectSaveNotice tone={stop.tone} said={stop.said} />
  // Beside the control the field belongs to when the form has one; otherwise
  // under the form.
  const providerStopped = stop !== null && stop.field === "provider"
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
              <ProviderRowTip provider={provider === "" ? globalDefault : provider}>
                <SelectTrigger {...field} className="w-full">
                  <SelectValue>
                    {(value: string) =>
                      value === "" ? (
                        <InheritedProviderName provider={globalDefault} />
                      ) : (
                        <ProviderName provider={value} within />
                      )
                    }
                  </SelectValue>
                </SelectTrigger>
              </ProviderRowTip>
              <SelectContent>
                <ProviderRowTip provider={globalDefault}>
                  <SelectItem value="">
                    <InheritedProviderName provider={globalDefault} />
                  </SelectItem>
                </ProviderRowTip>
                {providers.map((p) => (
                  <ProviderRowTip key={p} provider={p}>
                    <SelectItem value={p}>
                      <ProviderName provider={p} within />
                    </SelectItem>
                  </ProviderRowTip>
                ))}
              </SelectContent>
            </Select>
          )}
        </FormGroup>
        {providerStopped ? stopNotice : null}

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
        {stop !== null && !providerStopped ? stopNotice : null}
      </div>
    </Modal>
  )
}
