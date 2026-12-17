import { pastePayload } from "@/lib/fileDrop"
import {
  commandFileName,
  formatArgLine,
  splitArgLine,
  type SplitArgLineResult,
} from "@/lib/providerArgs"
import {
  isKnownCli,
  type KnownCliEntry,
  type ProviderEntry,
  type ProviderSettings,
  type ProvidersSnapshot,
  type ProviderUsage,
  type SaveProviderEntry,
  type SaveProvidersRequest,
  type WebDragDropPaste,
} from "@/lib/providersApi"
import { chip, prose, type Prose } from "@/lib/prose"

export type ProviderFilter = "all" | "built-in" | "yours"

export type ScrollMode = "auto" | "forward" | "scrollback"

export type ShippedField =
  | "command"
  | "args"
  | "resume_args"
  | "resume_wait_timeout_ms"
  | "install_hint"
  | "forward_scroll"
  | "web_dragdrop_paste"
  | "cli"
  | "track_conversations"
  | "track_status"
  | "approval_hook"

export type EditableProviderField =
  | "name"
  | "command"
  | "args"
  | "resumeArgs"
  | "resumeWaitTimeout"

export interface DraftProvider {
  /** Stable id for the dialog's life. */
  key: number
  /** Name loaded from the server, or null for one added or duplicated here. */
  originName: string | null
  built_in: boolean
  shipped: ProviderSettings | null
  usage: ProviderUsage
  name: string
  command: string
  argsText: string
  resumeArgsText: string
  resumeWaitTimeoutText: string
  installHint: string
  forwardScroll: boolean | null
  webDragDropPaste: WebDragDropPaste
  /** The CLI a wrapper runs, or null to let the command's name decide. */
  cli: string | null
  /** The `cli` the file holds when dux does not know it: kept as it is until the person
   * picks another, and offered in the select so they can come back to it. */
  savedUnknownCli: string | null
  trackConversations: boolean
  /** Whether dux shows the status the CLI reports for each tab. */
  trackStatus: boolean
  /** Whether dux passes its conversation hook to a CLI that asks to approve it; the dialog shows
   * the setting only for a provider that runs one, see `hookAskingCli`. */
  approvalHook: boolean
}

export type DraftProviderPatch = Partial<
  Pick<
    DraftProvider,
    | "name"
    | "command"
    | "argsText"
    | "resumeArgsText"
    | "resumeWaitTimeoutText"
    | "installHint"
    | "forwardScroll"
    | "webDragDropPaste"
    | "cli"
    | "trackConversations"
    | "trackStatus"
    | "approvalHook"
  >
>

export interface ProvidersEdit {
  items: DraftProvider[]
  baseline: ProvidersSnapshot
  /** Key of the replacement default chosen when deleting the current default, else null. */
  nextDefaultProviderKey: number | null
  selectedKey: number | null
  /** Monotonic key allocator so deleted keys are never reused in the same draft. */
  nextItemKey?: number
  /** Keys of newly-added providers the user already interacted with, kept across Set-aside/Restore. */
  touchedKeys?: readonly number[]
}

export interface ProviderFieldErrors {
  name?: Prose
  command?: Prose
  args?: Prose
  resumeArgs?: Prose
  resumeWaitTimeout?: Prose
}

export interface ProviderProblem {
  key: number
  field: EditableProviderField
  message: Prose
}

export const SAMPLE_DROPPED_PATH = "/home/you/My Project/it's here.png"

export const SCROLL_MODE_OPTIONS: readonly {
  value: ScrollMode
  label: string
  description: string
}[] = [
  {
    value: "auto",
    label: "Automatic",
    description:
      "The mouse wheel goes to the program when the program asks for the mouse. Otherwise it scrolls the history dux keeps.",
  },
  {
    value: "forward",
    label: "Send to the program",
    description:
      "Always send scrolling to the program, even when it has not asked for the mouse.",
  },
  {
    value: "scrollback",
    label: "Scroll in dux",
    description:
      "Always scroll the history dux keeps instead of sending scrolling to the program.",
  },
]

/** The choices for which CLI a provider runs: by the command's name, or one of `clis`, the
 * CLIs dux knows. */
function cliOptions(
  clis: readonly KnownCliEntry[],
): readonly { value: string | null; label: string }[] {
  return [
    { value: null, label: "By the command's name" },
    ...clis.map((cli) => ({ value: cli.name, label: cli.display_name })),
  ]
}

export function cliLabel(cli: string | null, clis: readonly KnownCliEntry[]): string {
  if (cli !== null && !isKnownCli(cli, clis)) return `${cli} (dux does not know it)`
  return clis.find((known) => known.name === cli)?.display_name ?? "By the command's name"
}

/** `names` in a sentence: "a", "a and b", "a, b and c". */
export function namesInSentence(names: readonly string[]): string {
  if (names.length <= 1) return names.join("")
  return `${names.slice(0, -1).join(", ")} and ${names[names.length - 1]}`
}

/** The choices for `item`: the CLIs dux knows, then the value the file holds when dux does
 * not know it. */
export function cliOptionsFor(
  item: DraftProvider,
  clis: readonly KnownCliEntry[],
): readonly { value: string | null; label: string }[] {
  return item.savedUnknownCli === null
    ? cliOptions(clis)
    : [
        ...cliOptions(clis),
        { value: item.savedUnknownCli, label: cliLabel(item.savedUnknownCli, clis) },
      ]
}

/** What to say under the CLI choice when it holds a value dux does not know. */
export function unknownCliNote(item: DraftProvider, clis: readonly KnownCliEntry[]): Prose | null {
  if (item.cli === null || isKnownCli(item.cli, clis)) return null
  return prose`dux does not know the CLI ${chip(item.cli)}, so it runs this provider's command as configured and never asks it for its version. Choose one of the CLIs above to change it.`
}

export function trackingLabel(track: boolean): string {
  return track ? "Each tab keeps its own" : "As configured"
}

export function statusSourceLabel(track: boolean): string {
  return track ? "As the CLI reports it" : "From the screen"
}

/** The choice of the hook setting for `cli`, the CLI that asks to approve the hook. */
export function approvalHookLabel(passed: boolean, cli: KnownCliEntry): string {
  return passed ? `Passed to ${cli.display_name}` : "Not passed"
}

/** The CLI a draft provider runs when it asks to approve dux's hook, which is what reads
 * the hook setting: its `cli` names it, or with none named, its command's file name. */
export function hookAskingCli(
  item: Pick<DraftProvider, "cli" | "command">,
  clis: readonly KnownCliEntry[],
): KnownCliEntry | null {
  const name = item.cli ?? commandFileName(item.command)
  const cli = clis.find((known) => known.name === name)
  return cli?.hook_needs_approval ? cli : null
}

export const PASTE_MODE_OPTIONS: readonly {
  value: WebDragDropPaste
  label: string
}[] = [
  { value: "bare", label: "As is" },
  { value: "single_quoted", label: "In single quotes" },
  { value: "double_quoted", label: "In double quotes" },
  { value: "backslash_escaped", label: "With backslashes" },
]

const EMPTY_USAGE: ProviderUsage = {
  is_default: false,
  projects: [],
  agents: [],
  tabs: [],
}

const VALID_PROVIDER_NAME = /^[A-Za-z0-9_-]+$/

export function isValidProviderName(name: string): boolean {
  return VALID_PROVIDER_NAME.test(name)
}

export function scrollModeOf(forwardScroll: boolean | null): ScrollMode {
  if (forwardScroll === true) return "forward"
  if (forwardScroll === false) return "scrollback"
  return "auto"
}

export function forwardScrollOf(mode: ScrollMode): boolean | null {
  if (mode === "forward") return true
  if (mode === "scrollback") return false
  return null
}

export function scrollModeLabel(forwardScroll: boolean | null): string {
  const mode = scrollModeOf(forwardScroll)
  return SCROLL_MODE_OPTIONS.find((option) => option.value === mode)?.label ?? "Automatic"
}

export function pasteModeLabel(paste: WebDragDropPaste): string {
  return PASTE_MODE_OPTIONS.find((option) => option.value === paste)?.label ?? "As is"
}

export function droppedPathExample(paste: WebDragDropPaste): string {
  return pastePayload(SAMPLE_DROPPED_PATH, paste).trimEnd()
}

function entryToDraft(
  entry: ProviderEntry,
  key: number,
  clis: readonly KnownCliEntry[],
): DraftProvider {
  return {
    key,
    originName: entry.name,
    built_in: entry.built_in,
    shipped: entry.shipped ? cloneSettings(entry.shipped) : null,
    usage: cloneUsage(entry.usage),
    name: entry.name,
    command: entry.settings.command,
    argsText: formatArgLine(entry.settings.args),
    resumeArgsText: formatArgLine(entry.settings.resume_args),
    resumeWaitTimeoutText: String(entry.settings.resume_wait_timeout_ms),
    installHint: entry.settings.install_hint ?? "",
    forwardScroll: entry.settings.forward_scroll,
    webDragDropPaste: entry.settings.web_dragdrop_paste,
    cli: entry.settings.cli,
    savedUnknownCli:
      entry.settings.cli !== null && !isKnownCli(entry.settings.cli, clis)
        ? entry.settings.cli
        : null,
    trackConversations: entry.settings.track_conversations,
    trackStatus: entry.settings.track_status,
    approvalHook: entry.settings.approval_hook,
  }
}

function cloneSettings(settings: ProviderSettings): ProviderSettings {
  return {
    ...settings,
    args: [...settings.args],
    resume_args: [...settings.resume_args],
  }
}

function cloneUsage(usage: ProviderUsage): ProviderUsage {
  return {
    is_default: usage.is_default,
    projects: usage.projects.map((p) => ({ ...p })),
    agents: usage.agents.map((a) => ({ ...a })),
    tabs: usage.tabs.map((t) => ({ ...t })),
  }
}

function cloneSnapshot(snapshot: ProvidersSnapshot): ProvidersSnapshot {
  return {
    default_provider: snapshot.default_provider,
    version: snapshot.version,
    providers: snapshot.providers.map((p) => ({
      name: p.name,
      built_in: p.built_in,
      settings: cloneSettings(p.settings),
      shipped: p.shipped ? cloneSettings(p.shipped) : null,
      usage: cloneUsage(p.usage),
    })),
    clis: snapshot.clis.map((cli) => ({ ...cli })),
  }
}

export function savedProvidersEdit(snapshot: ProvidersSnapshot): ProvidersEdit {
  const baseline = cloneSnapshot(snapshot)
  return {
    items: baseline.providers.map((entry, key) => entryToDraft(entry, key, baseline.clis)),
    baseline,
    nextDefaultProviderKey: null,
    selectedKey: null,
    nextItemKey: baseline.providers.length,
    touchedKeys: [],
  }
}

export function nextKey(items: readonly DraftProvider[]): number {
  return items.reduce((max, item) => Math.max(max, item.key), -1) + 1
}

export function addProvider(
  items: readonly DraftProvider[],
  key: number = nextKey(items),
): { items: DraftProvider[]; key: number } {
  const created: DraftProvider = {
    key,
    originName: null,
    built_in: false,
    shipped: null,
    usage: cloneUsage(EMPTY_USAGE),
    name: "",
    command: "",
    argsText: "",
    resumeArgsText: "",
    resumeWaitTimeoutText: "0",
    installHint: "",
    forwardScroll: null,
    webDragDropPaste: "bare",
    cli: null,
    savedUnknownCli: null,
    trackConversations: true,
    trackStatus: true,
    approvalHook: true,
  }
  return { items: [...items, created], key }
}

export function updateProvider(
  items: readonly DraftProvider[],
  key: number,
  patch: DraftProviderPatch,
): DraftProvider[] {
  return items.map((item) => (item.key === key ? { ...item, ...patch } : item))
}

/** Duplicates a provider as a custom entry under the first free `-copy` name,
 * or untitled when the source name is empty or invalid. */
export function duplicateProvider(
  items: readonly DraftProvider[],
  key: number,
  copyKey: number = nextKey(items),
): { items: DraftProvider[]; key: number } | null {
  const source = items.find((item) => item.key === key)
  if (!source) return null
  const trimmed = source.name.trim()
  let name = ""
  if (trimmed !== "" && isValidProviderName(trimmed)) {
    const taken = new Set(items.map((item) => item.name.trim()))
    const base = `${trimmed}-copy`
    name = base
    for (let n = 2; taken.has(name); n++) {
      name = `${base}-${n}`
    }
  }
  const copy: DraftProvider = {
    ...source,
    key: copyKey,
    originName: null,
    built_in: false,
    shipped: null,
    usage: cloneUsage(EMPTY_USAGE),
    name,
    // A new provider cannot start with a CLI dux does not know, which only the value the
    // file held can be.
    cli: source.cli !== source.savedUnknownCli ? source.cli : null,
    savedUnknownCli: null,
  }
  return { items: [...items, copy], key: copyKey }
}

export function removeProvider(
  edit: ProvidersEdit,
  key: number,
  nextDefaultKey: number | null,
): ProvidersEdit {
  const items = edit.items.filter((item) => item.key !== key)
  const nextDefaultProviderKey =
    nextDefaultKey !== null
      ? nextDefaultKey
      : edit.nextDefaultProviderKey === key
        ? null
        : edit.nextDefaultProviderKey
  return {
    ...edit,
    items,
    nextDefaultProviderKey,
  }
}

export function resetToShipped(
  items: readonly DraftProvider[],
  key: number,
): DraftProvider[] {
  return items.map((item) => {
    if (item.key !== key || !item.built_in || item.shipped === null) return item
    return {
      ...item,
      command: item.shipped.command,
      argsText: formatArgLine(item.shipped.args),
      resumeArgsText: formatArgLine(item.shipped.resume_args),
      resumeWaitTimeoutText: String(item.shipped.resume_wait_timeout_ms),
      installHint: item.shipped.install_hint ?? "",
      forwardScroll: item.shipped.forward_scroll,
      webDragDropPaste: item.shipped.web_dragdrop_paste,
      cli: item.shipped.cli,
      trackConversations: item.shipped.track_conversations,
      trackStatus: item.shipped.track_status,
      approvalHook: item.shipped.approval_hook,
    }
  })
}

export function effectiveDefaultKey(edit: ProvidersEdit): number | null {
  if (edit.nextDefaultProviderKey !== null) {
    const chosen = edit.items.find((item) => item.key === edit.nextDefaultProviderKey)
    if (chosen) return chosen.key
  }
  const byOrigin = edit.items.find((item) => item.originName === edit.baseline.default_provider)
  return byOrigin?.key ?? null
}

export function effectiveDefaultName(edit: ProvidersEdit): string {
  const key = effectiveDefaultKey(edit)
  if (key !== null) {
    const item = edit.items.find((entry) => entry.key === key)
    if (item) {
      const trimmed = item.name.trim()
      if (trimmed !== "") return trimmed
      if (item.originName !== null) return item.originName
    }
  }
  return edit.baseline.default_provider
}

export function isEffectiveDefault(edit: ProvidersEdit, item: DraftProvider): boolean {
  return effectiveDefaultKey(edit) === item.key
}

export function isProviderInUse(usage: ProviderUsage, isDefault: boolean): boolean {
  return (
    isDefault ||
    usage.projects.length > 0 ||
    usage.agents.length > 0 ||
    usage.tabs.length > 0
  )
}

type ParsedTimeout =
  | { ok: true; value: number }
  | { ok: false; reason: "invalid" | "too-large" }

function parseTimeoutMs(raw: string): ParsedTimeout {
  const trimmed = raw.trim()
  if (trimmed === "") return { ok: true, value: 0 }
  if (!/^\d+$/.test(trimmed)) return { ok: false, reason: "invalid" }
  const value = Number(trimmed)
  if (!Number.isSafeInteger(value) || value < 0) return { ok: false, reason: "too-large" }
  return { ok: true, value }
}

function sameStringArray(a: readonly string[], b: readonly string[]): boolean {
  return a.length === b.length && a.every((v, i) => v === b[i])
}

function fieldDiffersFromSettings(
  item: DraftProvider,
  ref: ProviderSettings,
  field: ShippedField,
): boolean {
  switch (field) {
    case "command":
      return item.command.trim() !== ref.command.trim()
    case "args": {
      const parsed = splitArgLine(item.argsText)
      return !parsed.ok || !sameStringArray(parsed.args, ref.args)
    }
    case "resume_args": {
      const parsed = splitArgLine(item.resumeArgsText)
      return !parsed.ok || !sameStringArray(parsed.args, ref.resume_args)
    }
    case "resume_wait_timeout_ms": {
      const parsed = parseTimeoutMs(item.resumeWaitTimeoutText)
      return !parsed.ok || parsed.value !== ref.resume_wait_timeout_ms
    }
    case "install_hint":
      return (item.installHint.trim() || null) !== (ref.install_hint?.trim() || null)
    case "forward_scroll":
      return item.forwardScroll !== ref.forward_scroll
    case "web_dragdrop_paste":
      return item.webDragDropPaste !== ref.web_dragdrop_paste
    case "cli":
      return item.cli !== ref.cli
    case "track_conversations":
      return item.trackConversations !== ref.track_conversations
    case "track_status":
      return item.trackStatus !== ref.track_status
    case "approval_hook":
      return item.approvalHook !== ref.approval_hook
  }
}

const ALL_SHIPPED_FIELDS: readonly ShippedField[] = [
  "command",
  "args",
  "resume_args",
  "resume_wait_timeout_ms",
  "install_hint",
  "forward_scroll",
  "web_dragdrop_paste",
  "cli",
  "track_conversations",
  "track_status",
  "approval_hook",
]

export function fieldDiffersFromShipped(item: DraftProvider, field: ShippedField): boolean {
  if (!item.built_in || item.shipped === null) return false
  return fieldDiffersFromSettings(item, item.shipped, field)
}

export function differsFromShipped(item: DraftProvider): boolean {
  if (!item.built_in || item.shipped === null) return false
  return ALL_SHIPPED_FIELDS.some((field) => fieldDiffersFromSettings(item, item.shipped!, field))
}

export function shippedFieldNote(
  item: DraftProvider,
  field: ShippedField,
  clis: readonly KnownCliEntry[],
): Prose | null {
  if (!fieldDiffersFromShipped(item, field) || item.shipped === null) return null
  const s = item.shipped
  switch (field) {
    case "command":
      return prose`dux ships ${chip(s.command)} for this provider.`
    case "args":
      return s.args.length === 0
        ? prose`dux ships this provider with no arguments.`
        : prose`dux ships ${chip(formatArgLine(s.args))} for this provider.`
    case "resume_args":
      return s.resume_args.length === 0
        ? prose`dux ships this provider with no arguments to reopen a session.`
        : prose`dux ships ${chip(formatArgLine(s.resume_args))} for this provider.`
    case "resume_wait_timeout_ms":
      return s.resume_wait_timeout_ms === 0
        ? prose`dux ships 0 milliseconds (no limit) for this provider.`
        : prose`dux ships ${s.resume_wait_timeout_ms} milliseconds for this provider.`
    case "install_hint":
      return !s.install_hint
        ? prose`dux ships this provider with no install hint.`
        : prose`dux ships ${chip(s.install_hint)} for this provider.`
    case "forward_scroll":
      return prose`dux ships ${scrollModeLabel(s.forward_scroll)} for this provider.`
    case "web_dragdrop_paste":
      return prose`dux ships ${pasteModeLabel(s.web_dragdrop_paste)} for this provider.`
    case "cli":
      return s.cli === null
        ? prose`dux ships this provider with no CLI named, so the command's name decides.`
        : prose`dux ships ${cliLabel(s.cli, clis)} for this provider.`
    case "track_conversations":
      return prose`dux ships ${trackingLabel(s.track_conversations)} for this provider.`
    case "track_status":
      return prose`dux ships ${statusSourceLabel(s.track_status)} for this provider.`
    case "approval_hook": {
      const asking = hookAskingCli(item, clis)
      return asking === null
        ? null
        : prose`dux ships ${approvalHookLabel(s.approval_hook, asking)} for this provider.`
    }
  }
}

export function isModifiedFromBaseline(
  item: DraftProvider,
  baseline: ProvidersSnapshot,
): boolean {
  if (item.originName === null) return true
  const saved = baseline.providers.find((entry) => entry.name === item.originName)
  if (!saved) return true
  if (item.name.trim() !== saved.name) return true
  return ALL_SHIPPED_FIELDS.some((field) => fieldDiffersFromSettings(item, saved.settings, field))
}

export function changeCount(edit: ProvidersEdit): number {
  let count = edit.items.filter((item) => isModifiedFromBaseline(item, edit.baseline)).length
  const keptOrigins = new Set(
    edit.items.flatMap((item) => (item.originName === null ? [] : [item.originName])),
  )
  for (const saved of edit.baseline.providers) {
    if (!keptOrigins.has(saved.name)) count += 1
  }
  return count
}

export function providerRowSubtitle(item: DraftProvider): string {
  const cmd = item.command.trim()
  if (cmd === "") return ""
  const args = item.argsText.trim()
  return args === "" ? cmd : `${cmd} ${args}`
}

export function providerRowMeta(
  item: DraftProvider,
): "Built in" | "Built in, changed" | "Yours" {
  if (!item.built_in) return "Yours"
  return differsFromShipped(item) ? "Built in, changed" : "Built in"
}

export function matchesProviderFilter(item: DraftProvider, filter: ProviderFilter): boolean {
  if (filter === "built-in") return item.built_in
  if (filter === "yours") return !item.built_in
  return true
}

export function matchesProviderSearch(item: DraftProvider, needle: string): boolean {
  if (needle === "") return true
  return (
    item.name.toLowerCase().includes(needle) ||
    item.command.toLowerCase().includes(needle) ||
    item.argsText.toLowerCase().includes(needle) ||
    item.resumeArgsText.toLowerCase().includes(needle) ||
    item.installHint.toLowerCase().includes(needle)
  )
}

function argLineErrorProse(result: Extract<SplitArgLineResult, { ok: false }>): Prose {
  if (result.quote === '"') return prose`Close the opening double quote in these arguments.`
  if (result.quote === "'") return prose`Close the opening single quote in these arguments.`
  return prose`Remove the trailing backslash, or put a character after it.`
}

export function providerFieldErrors(
  item: DraftProvider,
  allItems: readonly DraftProvider[],
): ProviderFieldErrors {
  const errors: ProviderFieldErrors = {}
  const trimmedName = item.name.trim()

  if (!item.built_in) {
    if (trimmedName === "") {
      errors.name = prose`Type a name for this provider.`
    } else if (!isValidProviderName(trimmedName)) {
      errors.name = /\s/.test(trimmedName)
        ? prose`${chip(trimmedName)} has a space in it. A name can use only ASCII letters, digits, ${chip("-")} and ${chip("_")}.`
        : prose`${chip(trimmedName)} uses characters a provider name cannot hold. A name can use only ASCII letters, digits, ${chip("-")} and ${chip("_")}.`
    } else if (
      allItems.some((other) => other.key !== item.key && other.name.trim() === trimmedName)
    ) {
      errors.name = prose`Another provider is already named ${chip(trimmedName)}. Choose a different name.`
    }
  }

  if (item.command.trim() === "") {
    errors.command = prose`Type the program dux should run for this provider.`
  }

  const parsedArgs = splitArgLine(item.argsText)
  if (!parsedArgs.ok) {
    errors.args = argLineErrorProse(parsedArgs)
  }

  const parsedResume = splitArgLine(item.resumeArgsText)
  if (!parsedResume.ok) {
    errors.resumeArgs = argLineErrorProse(parsedResume)
  }

  const parsedTimeout = parseTimeoutMs(item.resumeWaitTimeoutText)
  if (!parsedTimeout.ok) {
    errors.resumeWaitTimeout =
      parsedTimeout.reason === "too-large"
        ? prose`That wait time is too large. Enter 0 for no limit, or a smaller number of milliseconds.`
        : prose`Enter 0 or a whole number of milliseconds.`
  }

  return errors
}

function problemMessageFor(
  item: DraftProvider,
  field: EditableProviderField,
  fieldError: Prose,
): Prose {
  const name = item.name.trim()
  if (field === "name") {
    return name === "" ? prose`Every provider needs a name.` : fieldError
  }
  if (field === "command") {
    return name === ""
      ? prose`An untitled provider needs a command.`
      : prose`Provider ${chip(name)} needs a command.`
  }
  if (field === "args") {
    return name === ""
      ? prose`An untitled provider has an invalid arguments line.`
      : prose`Provider ${chip(name)} has an invalid arguments line.`
  }
  if (field === "resumeArgs") {
    return name === ""
      ? prose`An untitled provider has an invalid arguments line for reopening a session.`
      : prose`Provider ${chip(name)} has an invalid arguments line for reopening a session.`
  }
  return name === ""
    ? prose`An untitled provider needs a valid wait time in milliseconds.`
    : prose`Provider ${chip(name)} needs a valid wait time in milliseconds.`
}

const FIELD_ORDER: readonly EditableProviderField[] = [
  "name",
  "command",
  "args",
  "resumeArgs",
  "resumeWaitTimeout",
]

function firstProblemOf(
  item: DraftProvider,
  allItems: readonly DraftProvider[],
): ProviderProblem | null {
  const errors = providerFieldErrors(item, allItems)
  for (const field of FIELD_ORDER) {
    const fieldError = errors[field]
    if (fieldError !== undefined) {
      return { key: item.key, field, message: problemMessageFor(item, field, fieldError) }
    }
  }
  return null
}

/** First validation problem across the whole draft (used to hold off Save). */
export function firstDraftProblem(items: readonly DraftProvider[]): ProviderProblem | null {
  for (const item of items) {
    const found = firstProblemOf(item, items)
    if (found !== null) return found
  }
  return null
}

export function isBlankNewProvider(item: DraftProvider): boolean {
  return (
    item.originName === null &&
    item.name === "" &&
    item.command === "" &&
    item.argsText === "" &&
    item.resumeArgsText === "" &&
    item.resumeWaitTimeoutText === "0" &&
    item.installHint === "" &&
    item.forwardScroll === null &&
    item.webDragDropPaste === "bare" &&
    item.cli === null &&
    item.trackConversations &&
    item.trackStatus &&
    item.approvalHook
  )
}

export function shouldShowProviderErrors(
  item: DraftProvider,
  touched: ReadonlySet<number>,
): boolean {
  return item.originName !== null || touched.has(item.key) || !isBlankNewProvider(item)
}

/** First visible validation problem; skips an untouched blank new provider while
 * active, and checks the active row first to avoid duplicate off-screen banners. */
export function visibleDraftProblem(
  items: readonly DraftProvider[],
  touched: ReadonlySet<number>,
  activeKey: number | null,
): ProviderProblem | null {
  if (activeKey !== null) {
    const active = items.find((item) => item.key === activeKey)
    if (active && shouldShowProviderErrors(active, touched)) {
      const found = firstProblemOf(active, items)
      if (found !== null) return found
    }
  }
  for (const item of items) {
    if (item.key === activeKey) continue
    const found = firstProblemOf(item, items)
    if (found !== null) return found
  }
  return null
}

/** Build the whole-set `PUT /api/v1/providers` payload for a valid draft. */
export function buildSaveRequest(edit: ProvidersEdit): SaveProvidersRequest {
  const providers: SaveProviderEntry[] = edit.items.map((item) => {
    const name = item.name.trim()
    const parsedArgs = splitArgLine(item.argsText)
    const parsedResume = splitArgLine(item.resumeArgsText)
    const parsedTimeout = parseTimeoutMs(item.resumeWaitTimeoutText)
    const timeout = parsedTimeout.ok ? parsedTimeout.value : 0
    const hint = item.installHint.trim()
    const entry: SaveProviderEntry = {
      name,
      settings: {
        command: item.command.trim(),
        args: parsedArgs.ok ? parsedArgs.args : [],
        resume_args: parsedResume.ok ? parsedResume.args : [],
        resume_wait_timeout_ms: timeout,
        install_hint: hint === "" ? null : hint,
        forward_scroll: item.forwardScroll,
        web_dragdrop_paste: item.webDragDropPaste,
        cli: item.cli,
        track_conversations: item.trackConversations,
        track_status: item.trackStatus,
        approval_hook: item.approvalHook,
      },
    }
    if (item.originName === null) {
      entry.is_new = true
    } else if (item.originName !== name) {
      entry.renamed_from = item.originName
    }
    return entry
  })

  const request: SaveProvidersRequest = {
    providers,
    version: edit.baseline.version,
  }

  if (edit.nextDefaultProviderKey !== null) {
    const replacement = edit.items.find((item) => item.key === edit.nextDefaultProviderKey)
    if (replacement) {
      request.default_provider = replacement.name.trim()
    }
  }

  return request
}
