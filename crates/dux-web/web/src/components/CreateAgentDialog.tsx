import { ActionButton } from "@/components/ui/action-button"
import {
  AgentNameInput,
  RandomizeNameCheckbox,
} from "@/components/AgentNameFields"
import { DIALOG_ACTION_PURPOSE, Modal, useHeldWhileClosed } from "@/components/modal"
import { CheckboxRow } from "@/components/CheckboxRow"
import { ConfirmRefusal } from "@/components/ConfirmRefusal"
import { StartsProviderNote } from "@/components/ProviderWarningIcon"
import { ReviewCopyQuestion } from "@/components/ReviewCopyQuestion"
import { StatusPill } from "@/components/StatusPill"
import { FormGroup, type FieldWiring } from "@/components/ui/form-group"
import { Input } from "@/components/ui/input"
import { copyUncommittedLabelProse, type Prose, renderProse } from "@/lib/prose"
import type { KeyboardEvent } from "react"
import {
  createAgentDialogView,
  createAgentFormView,
} from "@/components/createAgentDialogView"
import type { CreateAgentDialogView } from "@/components/createAgentDialogView"
import {
  closeCreateAgent,
  closeExistingBranch,
  openNewAgentPicker,
  setCreateAgentDraft,
  setCreateAgentPrInput,
  setCreateAgentReviewCopyAgreed,
  setPendingPrReference,
  submitNameDialog,
  toggleCreateAgentCopyChanges,
  toggleCreateAgentRandomize,
  useDux,
  type CreateAgentTarget,
  type DuxState,
} from "@/lib/store"

export function CreateAgentDialog() {
  const live = useDux()
  const open = live.createAgentTarget !== null
  const createAgentTarget = useHeldWhileClosed(open, live.createAgentTarget)
  const createAgentDraft = useHeldWhileClosed(open, live.createAgentDraft)
  const createAgentRandomize = useHeldWhileClosed(open, live.createAgentRandomize)
  const createAgentCopyChanges = useHeldWhileClosed(open, live.createAgentCopyChanges)
  const createAgentCopyWarning = useHeldWhileClosed(open, live.createAgentCopyWarning)
  const createAgentUncommittedFiles = useHeldWhileClosed(open, live.createAgentUncommittedFiles)
  const createAgentNamePending = useHeldWhileClosed(open, live.createAgentNamePending)
  const createAgentPrInput = useHeldWhileClosed(open, live.createAgentPrInput)
  const createAgentPrResolving = useHeldWhileClosed(open, live.createAgentPrResolving)
  const createAgentSubmitting = useHeldWhileClosed(open, live.createAgentSubmitting)
  const createAgentRefusal = useHeldWhileClosed(open, live.createAgentRefusal)
  const createAgentPrError = useHeldWhileClosed(open, live.createAgentPrError)
  const createAgentReviewCopy = useHeldWhileClosed(open, live.createAgentReviewCopy)
  const spine = useHeldWhileClosed(open, live.spine)
  const dialog = createAgentDialogView(createAgentTarget, spine)
  const launchProvider = launchProviderOf(createAgentTarget, spine)
  const form = createAgentFormView(
    dialog.kind,
    createAgentDraft,
    createAgentPrInput,
    createAgentPrResolving,
    createAgentReviewCopy !== null && !createAgentReviewCopy.agreed,
  )

  // While dux has a fork, nothing changes what it was asked for; the way out
  // stays. A fieldset does not reach the checkboxes, so they are told too.
  const held = createAgentSubmitting && dialog.kind === "fork"

  function handleSubmit() {
    if (form.submitDisabled) return
    submitNameDialog(createAgentDraft.trim())
  }

  return (
    <Modal
      kind="form"
      open={open && dialog.open}
      onClose={closeCreateAgent}
      // ConfirmUseExistingBranchDialog takes no history entry, so Back reaches
      // this form and dismisses that dialog instead of closing the form.
      beforeClose={() => {
        if (live.existingBranchTarget === null) return "close"
        closeExistingBranch()
        return "stay"
      }}
      // Skip a history entry when reopened by a server review-copy warning instead of a click.
      historyEntry={createAgentReviewCopy === null}
      title={renderProse(dialog.title)}
      description={dialog.description}
      submit={{
        label: createAgentPrResolving ? "Finding the project…" : dialog.submitLabel,
        tone: "primary",
        onSelect: handleSubmit,
        busy: createAgentPrResolving || createAgentSubmitting,
        disabledReason: form.submitRefusal,
      }}
    >
      <fieldset disabled={held} className="contents">
        <PrReferenceFields
          dialog={dialog}
          value={createAgentPrInput}
          error={createAgentPrError}
          onSubmit={handleSubmit}
        />
        <BranchNameField
          dialog={dialog}
          value={createAgentDraft}
          invalid={form.invalidName}
          generating={createAgentNamePending}
          onSubmit={handleSubmit}
        />
        {launchProvider !== null ? <StartsProviderNote provider={launchProvider} /> : null}
        <AgentOptions
          showCopyChanges={dialog.showCopyChanges}
          randomize={createAgentRandomize}
          copyChanges={createAgentCopyChanges}
          uncommittedFiles={createAgentUncommittedFiles ?? null}
          // An attach starts at the branch it names, never from origin.
          copyWarning={live.existingBranchTarget ? null : createAgentCopyWarning}
          held={held}
        />
      </fieldset>
      {createAgentReviewCopy && (
        <ReviewCopyQuestion
          warning={createAgentReviewCopy.warning}
          agreed={createAgentReviewCopy.agreed}
          onAgreedChange={setCreateAgentReviewCopyAgreed}
        />
      )}
      <ConfirmRefusal refusal={createAgentRefusal} />
    </Modal>
  )
}

/** The provider the dialog's agent starts on: its project's default, or a fork's own. */
function launchProviderOf(
  target: CreateAgentTarget | null,
  spine: DuxState["spine"],
): string | null {
  if (target === null) return null
  if (target.kind === "fork") {
    return spine?.sessions.find((item) => item.id === target.sessionId)?.provider ?? null
  }
  if (target.projectId === null) return null
  return spine?.projects.find((p) => p.id === target.projectId)?.default_provider ?? null
}

function handleEnter(
  event: KeyboardEvent<HTMLInputElement>,
  onSubmit: () => void,
): void {
  if (event.key !== "Enter") return
  event.preventDefault()
  onSubmit()
}

function chooseExistingProject(reference: string): void {
  setPendingPrReference(reference.trim() || null)
  closeCreateAgent()
  openNewAgentPicker("from_pr")
}

const BRANCH_RULES = "Any name git accepts for a branch. This becomes the branch name."

function BranchNameField({
  dialog,
  value,
  invalid,
  generating,
  onSubmit,
}: {
  dialog: CreateAgentDialogView
  value: string
  invalid: boolean
  generating: boolean
  onSubmit: () => void
}) {
  const input = (field: FieldWiring, placeholder?: string) => (
    <AgentNameInput
      field={field}
      value={value}
      onChange={setCreateAgentDraft}
      onSubmit={onSubmit}
      placeholder={placeholder}
      generating={generating}
      autoFocus={false}
    />
  )
  return dialog.showPrFields ? (
    <FormGroup
      layout="stacked"
      control="single"
      label="Branch name"
      optional={dialog.nameOptional || undefined}
      notes={[{ words: BRANCH_RULES }]}
      invalid={invalid}
    >
      {(field) => input(field)}
    </FormGroup>
  ) : (
    <FormGroup
      layout="stacked"
      control="single"
      spokenName={dialog.nameOptional ? "Branch name (optional)" : "Branch name"}
      help={BRANCH_RULES}
      invalid={invalid}
    >
      {(field) => input(field, dialog.nameOptional ? "Branch name (optional)" : "Branch name")}
    </FormGroup>
  )
}

interface PrReferenceFieldsProps {
  dialog: CreateAgentDialogView
  value: string
  error: string | null
  onSubmit: () => void
}

function PrReferenceFields({
  dialog,
  value,
  error,
  onSubmit,
}: PrReferenceFieldsProps) {
  if (!dialog.showPrFields) return null
  return (
    <>
      <FormGroup layout="stacked" control="single" label="GitHub pull request" error={error} errorAnnounce="alert">
        {(field) => (
          <Input
            {...field}
            value={value}
            onChange={(event) => setCreateAgentPrInput(event.target.value)}
            onKeyDown={(event) => handleEnter(event, onSubmit)}
            placeholder={dialog.prPlaceholder}
          />
        )}
      </FormGroup>
      {dialog.showProjectPicker && (
        <div className="flex justify-start">
          {/* It leads to the project picker, alone under the form. */}
          <ActionButton purpose={DIALOG_ACTION_PURPOSE} onClick={() => chooseExistingProject(value)}>
            or choose an existing project
          </ActionButton>
        </div>
      )}
    </>
  )
}

interface AgentOptionsProps {
  showCopyChanges: boolean
  randomize: boolean
  copyChanges: boolean
  // How many files the project checkout has uncommitted; null until read.
  uncommittedFiles: number | null
  // Said while the copy box is ticked; see `createAgentCopyWarning` in the store.
  copyWarning: Prose | null
  held: boolean
}

function AgentOptions({
  showCopyChanges,
  randomize,
  copyChanges,
  uncommittedFiles,
  copyWarning,
  held,
}: AgentOptionsProps) {
  return (
    <>
      <RandomizeNameCheckbox
        checked={randomize}
        onToggle={toggleCreateAgentRandomize}
        disabled={held}
      />
      {showCopyChanges && (
        <CheckboxRow
          id="copy-uncommitted-changes"
          checked={copyChanges}
          onCheckedChange={toggleCreateAgentCopyChanges}
          disabled={held}
        >
          {renderProse(copyUncommittedLabelProse(uncommittedFiles))}
        </CheckboxRow>
      )}
      {showCopyChanges && copyChanges && copyWarning !== null && (
        <StatusPill tone="warning">{renderProse(copyWarning)}</StatusPill>
      )}
    </>
  )
}
