import { type ReactNode, useEffect, useRef, useState } from "react"
import { FolderOpen } from "lucide-react"

import { AgentNameInput, RandomizeNameCheckbox } from "@/components/AgentNameFields"
import { ConfirmRefusal } from "@/components/ConfirmRefusal"
import { useConfirmWait } from "@/hooks/use-confirm-wait"
import { FolderBrowseList } from "@/components/FolderBrowseList"
import { DIALOG_ACTION_PURPOSE, Modal, type ModalButtonAction, useModalLifetime } from "@/components/modal"
import { ProjectShortcutList } from "@/components/ProjectShortcutList"
import { ProviderSelect } from "@/components/ProviderSelect"
import { ActionButton } from "@/components/ui/action-button"
import { usePrefersReducedMotion } from "@/hooks/use-reduced-motion"
import { FormGroup } from "@/components/ui/form-group"
import { InlineCode } from "@/components/ui/inline-code"
import {
  agentFolderName,
  draftAfterRandomizeOff,
  generatedNameAfterEdit,
  INVALID_AGENT_NAME,
  isValidAgentName,
  sanitizeAgentName,
} from "@/lib/agentName"
import { standaloneAgentDefaultName } from "@/lib/agentWorkspace"
import { browseApi } from "@/lib/browseApi"
import { type Prose, prose, chip, renderProse } from "@/lib/prose"
import { sessionsApi } from "@/lib/sessionsApi"
import type { ProjectShortcutView } from "@/lib/types"
import {
  browseDir,
  closeStandaloneAgentPicker,
  createStandaloneAgent,
  createStandaloneAgentInNewFolder,
  useDux,
} from "@/lib/store"

/** Why the server's create would refuse a name for its folder: something is
 * already there, or an agent is recorded there (`agent`). */
interface FolderTaken {
  agent: string | null
}

function folderTakenWords(taken: FolderTaken): Prose {
  return taken.agent === null
    ? prose`A folder with that name is already there.`
    : prose`Agent ${chip(taken.agent)} already has that folder.`
}

function newFolderBlocker(name: string, taken: FolderTaken | null): string | Prose | null {
  if (name === "") return "Give the agent a name first."
  if (!isValidAgentName(name)) return INVALID_AGENT_NAME
  if (taken !== null) return folderTakenWords(taken)
  return null
}

type CreateWait = Pick<ReturnType<typeof useConfirmWait>, "pending" | "refusal" | "confirm">

interface StepParts {
  title: string
  description: string
  submit: ModalButtonAction
  body: ReactNode
  /** What the step's create is about, as the person chose and typed it. */
  draft: string
}

// Name step for creating a standalone agent in a new dux-managed folder;
// the taken-folder check here is advisory (the server enforces it atomically).
function useNewFolderStep(
  onUseExisting: () => void,
  provider: string | undefined,
  onProvider: (provider: string) => void,
  wait: CreateWait,
): StepParts {
  const randomizeByDefault = useDux().bootstrap?.randomize_agent_names_by_default ?? false
  // Snapshotted on open so later config updates do not flip the checkbox mid-flow.
  const [randomize, setRandomize] = useState(randomizeByDefault)
  const [name, setName] = useState("")
  // The name the box put in the field, so unticking clears it only while the
  // user has not changed it.
  const [generatedName, setGeneratedName] = useState<string | null>(null)
  const [generating, setGenerating] = useState(randomize)
  const [rootLabel, setRootLabel] = useState<string | null>(null)
  // Tagged with the checked name so a late reply cannot apply to a newer draft.
  const [takenAnswer, setTakenAnswer] = useState<{
    name: string
    taken: FolderTaken | null
  } | null>(null)

  useEffect(() => {
    let live = true
    if (randomize) {
      browseApi
        .agentName()
        .then((reply) => {
          if (!live) return
          const generated = sanitizeAgentName(reply.name)
          setName(generated)
          setGeneratedName(generated)
        })
        .catch(() => {})
        .finally(() => {
          if (live) setGenerating(false)
        })
    }
    return () => {
      live = false
    }
  }, [randomize])

  useEffect(() => {
    let live = true
    sessionsApi
      .newAgentFolder("")
      .then((reply) => {
        if (live) setRootLabel(reply.root_label)
      })
      .catch(() => {})
    return () => {
      live = false
    }
  }, [])

  function toggleRandomize() {
    if (!randomize) {
      setGenerating(true)
      setRandomize(true)
      return
    }
    // Unticking abandons a request in flight: its cleanup drops the reply.
    setName(draftAfterRandomizeOff(name, generatedName))
    setGeneratedName(null)
    setGenerating(false)
    setRandomize(false)
  }

  function editName(raw: string) {
    const next = sanitizeAgentName(raw)
    setName(next)
    setGeneratedName(generatedNameAfterEdit(next, generatedName))
  }

  const valid = name !== "" && isValidAgentName(name)
  useEffect(() => {
    if (!valid) return
    let live = true
    const timer = setTimeout(() => {
      sessionsApi
        .newAgentFolder(name)
        .then((reply) => {
          if (!live) return
          setRootLabel(reply.root_label)
          setTakenAnswer({
            name,
            taken: reply.taken ? { agent: reply.taken_by_agent ?? null } : null,
          })
        })
        .catch(() => {})
    }, 150)
    return () => {
      live = false
      clearTimeout(timer)
    }
  }, [name, valid])

  const taken = takenAnswer !== null && takenAnswer.name === name ? takenAnswer.taken : null
  const blocker = newFolderBlocker(name, taken)
  const error =
    name !== "" && !valid
      ? INVALID_AGENT_NAME
      : taken !== null
        ? renderProse(prose`${folderTakenWords(taken)} Pick another name.`)
        : null

  async function handleCreate() {
    if (blocker !== null || generating || wait.pending) return
    if (await wait.confirm(() => createStandaloneAgentInNewFolder(name, provider))) {
      closeStandaloneAgentPicker()
    }
  }

  return {
    draft: JSON.stringify([name, randomize, provider]),
    title: "New standalone agent",
    description:
      "An agent that works right in a folder and edits the files there. No branch, no copy, no git needed. Name it and dux makes a new folder for it, or use a folder you already have.",
    submit: {
      label: "Create agent",
      tone: "primary",
      onSelect: () => void handleCreate(),
      busy: wait.pending,
      disabledReason: generating ? "dux is still picking a name for the agent." : blocker,
    },
    body: (
      <>
        <FormGroup
          layout="stacked"
          control="single"
          label="Agent name"
          help={
            <>
              The agent runs in{" "}
              <InlineCode>{newAgentFolderLabel(rootLabel, valid ? name : null)}</InlineCode>. dux
              creates the folder.
            </>
          }
          error={error}
        >
          {(field) => (
            <AgentNameInput
              field={field}
              value={name}
              onChange={editName}
              onSubmit={() => void handleCreate()}
              generating={generating}
              autoFocus={false}
            />
          )}
        </FormGroup>
        <RandomizeNameCheckbox checked={randomize} onToggle={toggleRandomize} disabled={wait.pending} />
        <ProviderSelect
          labelled
          provider={provider ?? ""}
          onChange={onProvider}
          disabled={wait.pending}
        />
        <ConfirmRefusal refusal={wait.refusal} />
        {/* It leads to another step of the dialog, alone under the form. */}
        <div className="self-start">
          <ActionButton
            purpose={DIALOG_ACTION_PURPOSE}
            icon={FolderOpen}
            disabled={wait.pending}
            onClick={() => {
              if (!wait.pending) onUseExisting()
            }}
          >
            Use an existing folder or project…
          </ActionButton>
        </div>
      </>
    ),
  }
}

function newAgentFolderLabel(rootLabel: string | null, name: string | null): string {
  return `${rootLabel ?? "…"}/${name === null ? "…" : agentFolderName(name)}`
}

// Existing-folder step for creating a standalone agent; unlike AddProjectDialog,
// skips git inspection because standalone agents accept any folder untouched.
function useExistingFolderStep(
  provider: string | undefined,
  onProvider: (provider: string) => void,
  wait: CreateWait,
): StepParts {
  const { browsePath, browseEntries, browseLoading, standaloneProjectShortcuts, spine } =
    useDux()
  // One shortcut row per project, so the projects the app already holds say
  // how much room the list will take before the shortcuts answer.
  const knownProjects = spine?.projects.length ?? null
  const [selected, setSelected] = useState<string | null>(null)
  // Tracked by project id rather than comparing paths, since the server may
  // echo a different path spelling for the browsed directory.
  const [pickedProject, setPickedProject] = useState<string | null>(null)
  const [name, setName] = useState("")
  // Scroll the name block into view on selection without focusing (avoids raising phone keyboard).
  const reducedMotion = usePrefersReducedMotion()
  const nameBlock = useRef<HTMLDivElement | null>(null)
  // Re-reveal when late-arriving shortcuts push the block down or when
  // scrollbar-induced wrapping grows its height.
  const shortcutsShown = (standaloneProjectShortcuts?.rows.length ?? 0) > 0
  useEffect(() => {
    const block = nameBlock.current
    if (selected === null || block === null) return
    const reveal = (behavior: ScrollBehavior) =>
      block.scrollIntoView?.({ block: "nearest", behavior })
    reveal(reducedMotion ? "auto" : "smooth")
    if (typeof ResizeObserver !== "function") return
    // An observer reports once as it starts; that report is not a change,
    // and answering it would cut the glide short.
    let started = false
    const resized = new ResizeObserver(() => {
      if (started) reveal("auto")
      started = true
    })
    resized.observe(block)
    return () => resized.disconnect()
  }, [selected, shortcutsShown, reducedMotion])
  const invalidName = name !== "" && !isValidAgentName(name)

  async function handleCreate() {
    if (!selected || invalidName || wait.pending) return
    if (!(await wait.confirm(() => createStandaloneAgent(selected, name, provider)))) return
    setSelected(null)
    setPickedProject(null)
    setName("")
    closeStandaloneAgentPicker()
  }

  function handlePick(row: ProjectShortcutView) {
    setSelected(null)
    setPickedProject(null)
    void browseDir(row.path).then((landed) => {
      // Null: the browse failed (the store said why) or was replaced.
      if (landed === null) return
      setSelected(landed)
      setPickedProject(row.project_id)
    })
  }

  return {
    draft: JSON.stringify([selected, name, provider]),
    title: "Use an existing folder or project",
    description:
      "Pick any folder and a standalone agent runs there directly: no branch, no worktree, and dux never creates, moves or removes the folder.",
    submit: {
      label: "Create agent",
      tone: "primary",
      onSelect: () => void handleCreate(),
      busy: wait.pending,
      disabledReason: !selected
        ? "Choose a folder for the agent to run in first."
        : invalidName
          ? INVALID_AGENT_NAME
          : null,
    },
    body: (
      <>
      {standaloneProjectShortcuts === null ? (
        knownProjects === 0 ? null : (
          <ProjectShortcutList
            list={null}
            expectedRows={knownProjects}
            pickedProjectId={null}
            onPick={handlePick}
          />
        )
      ) : shortcutsShown ? (
        <ProjectShortcutList
          list={standaloneProjectShortcuts}
          pickedProjectId={selected === null ? null : pickedProject}
          onPick={handlePick}
        />
      ) : null}

      <FolderBrowseList
        shrinkable
        path={browsePath}
        entries={browseEntries}
        loading={browseLoading}
        commitLabel="Run an agent here"
        committed={selected === browsePath}
        onCommit={(path) => {
          if (path !== selected) setPickedProject(null)
          setSelected(path)
        }}
        onOpen={(entry) => {
          setSelected(null)
          setPickedProject(null)
          void browseDir(entry.path)
        }}
      />

      {selected ? (
        <div
          ref={nameBlock}
          data-standalone-name
          className="flex shrink-0 flex-col gap-2 pb-px"
        >
          {/* Default name mirrors the server's folder conversion and sits in help
            * rather than placeholder so long names are not truncated on phones. */}
          <FormGroup
            layout="stacked"
            control="single"
            spokenName="Agent name"
            help={
              invalidName ? null : (
                <>
                  Left empty, the agent is called{" "}
                  <InlineCode>{standaloneAgentDefaultName(selected)}</InlineCode>. Any name git
                  accepts for a branch works.
                </>
              )
            }
            notes={[{ words: <>The agent runs in <InlineCode>{selected}</InlineCode>.</> }]}
            error={invalidName ? INVALID_AGENT_NAME : null}
          >
            {(field) => (
              <AgentNameInput
                field={field}
                value={name}
                onChange={(raw) => setName(sanitizeAgentName(raw))}
                onSubmit={() => void handleCreate()}
                placeholder="Agent name (optional)"
                generating={false}
                autoFocus={false}
              />
            )}
          </FormGroup>
          <ProviderSelect
            labelled
            provider={provider ?? ""}
            onChange={onProvider}
            disabled={wait.pending}
          />
          <ConfirmRefusal refusal={wait.refusal} />
        </div>
      ) : null}
      </>
    ),
  }
}

/** One modal in two steps, so its history entry carries across them; each step
 * keeps what it holds while the other is shown. */
function StandaloneAgentSteps({ open, onClosed }: { open: boolean; onClosed: () => void }) {
  const [step, setStep] = useState<"name" | "folder">("name")
  // Shared across both steps so switching preserves the pick; undefined lets
  // the server apply its global default.
  const defaultProvider = useDux().bootstrap?.global_default_provider
  const [picked, setProvider] = useState<string | null>(null)
  const provider = picked ?? defaultProvider
  // The shown step's draft, which the steps below work out after the wait.
  const [draft, setDraft] = useState("")
  // One wait per step: a create pressed on one step is not the other's to show.
  const wait = useConfirmWait(open, step, draft)
  const named = useNewFolderStep(() => setStep("folder"), provider, setProvider, wait)
  const existing = useExistingFolderStep(provider, setProvider, wait)
  const shown = step === "name" ? named : existing
  if (shown.draft !== draft) setDraft(shown.draft)
  return (
    <Modal
      kind="form"
      open={open}
      onClose={closeStandaloneAgentPicker}
      onClosed={onClosed}
      size={step === "name" ? "lg" : "xl"}
      step={step}
      // Fixed height on the folder step so the explorer list is not squeezed.
      height={step === "name" ? "content" : "h680"}
      back={
        step === "folder"
          ? {
              label: "New standalone agent",
              // The step is what the create dux has is about.
              onSelect: () => {
                if (!wait.pending) setStep("name")
              },
              disabled: wait.pending,
            }
          : undefined
      }
      title={shown.title}
      description={shown.description}
      submit={shown.submit}
    >
      {/* While dux has the create, nothing changes what it was asked for;
        * the way out stays. */}
      <fieldset disabled={wait.pending} className="contents">
        {shown.body}
      </fieldset>
    </Modal>
  )
}

export function StandaloneAgentDialog() {
  const { standaloneAgentPickerOpen } = useDux()
  const life = useModalLifetime(standaloneAgentPickerOpen)
  // Keyed by the open, so the name and the choice start afresh on every one.
  return life.mounted ? (
    <StandaloneAgentSteps
      key={life.epoch}
      open={standaloneAgentPickerOpen}
      onClosed={life.onClosed}
    />
  ) : null
}
