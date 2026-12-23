import { Fragment, useEffect, useRef, useState } from "react"
import type { KeyboardEvent, RefObject } from "react"
import { ProviderName, ProviderRowTip } from "@/components/ProviderWarningIcon"
import {
  Bot,
  Check,
  ChevronRight,
  CircleCheck,
  CircleDot,
  FileCode,
  RotateCcw,
  Undo2,
  ZoomOut,
  type LucideIcon,
} from "lucide-react"
import {
  notifyError,
  notifyInfo,
  notifySuccess,
  notifyWarning,
} from "@/lib/notify"

import { joinWords } from "@/lib/changedFiles"
import { unsavedChangesLabel } from "@/lib/unsavedChanges"
import { DialogCallout } from "@/components/DialogCallout"
import { ExplainedWhenDisabled } from "@/components/ExplainedWhenDisabled"
import { Modal, useModalLifetime, type ModalCloseReason } from "@/components/modal"
import {
  CHANGED_LABEL,
  TOPIC_ICON,
  buildWrites,
  defaultValueText,
  resetValue,
  rowMatches,
  rowMeta,
  sameValue,
  searchWords,
  settingSearchFields,
  settingsLabel,
  topicLabel,
  valueText,
  zeroText,
  type View,
} from "@/components/preferencesModel"
import { MatchHighlight } from "@/components/MatchHighlight"
import { SimpleTooltip } from "@/components/SimpleTooltip"
import { SearchField } from "@/components/ui/search-field"
import { FormGroup, FormSection, type FieldWiring, type NoteLine, type TextBoxWiring } from "@/components/ui/form-group"
import { ActionButton } from "@/components/ui/action-button"
import { EmptyState } from "@/components/ui/empty"
import { Input } from "@/components/ui/input"
import { InlineCode } from "@/components/ui/inline-code"
import { ScrollArea } from "@/components/ui/scroll-area"
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { Switch } from "@/components/ui/switch"
import {
  DEFAULT_FAVICON_HREF,
  FAVICON_COLORS,
  duckFaviconDataUri,
} from "@/lib/favicon"
import { FOCUS_RING } from "@/lib/focusRing"
import {
  SETTING_TOPICS,
  allSettingDescriptors,
  topicSettings,
  type SettingDescriptor,
  type SettingTopic,
  type SettingValue,
} from "@/lib/settingsDescriptors"
import type { AuthStatus } from "@/lib/authApi"
import {
  changePassword,
  refreshAuthStatus,
  reportUnauthorized,
  useAuthPhase,
} from "@/lib/authGate"
import { EDIT_CONFIG_TITLE } from "@/lib/appMenu"
import { type Taken, configApi } from "@/lib/configApi"
import {
  STRENGTH_LABELS,
  estimateStrength,
  passwordMinimums,
  passwordWrite,
  type PasswordDraft,
  type Strength,
} from "@/lib/passwordStrength"
import { firstPasswordUnavailable, storedNotInForceSentence } from "@/lib/authErrors"
import { inlineCodeProse, renderInlineCode } from "@/lib/inlineMarkdown"
import { matchCharRanges } from "@/lib/searchMatch"
import { hintsApi } from "@/lib/hintsApi"
import { forgetHintsAskedThisPage } from "@/lib/teachingHints"
import { useIsCoarsePointer } from "@/hooks/use-coarse-pointer"
import { useIsMobile } from "@/hooks/use-mobile"
import { chip, wireProse } from "@/lib/prose"
import {
  changesPaneVisible,
  closeCustomizeWebapp,
  currentBootstrap,
  mobileAccessoryBarVisible,
  openConfigEditor,
  openProvidersDialog,
  saveSettings,
  setAsidePreferencesDraft,
  setChangesPaneVisibility,
  setInstanceIdentity,
  toggleGithubIntegration,
  useDux,
} from "@/lib/store"
import { cn } from "@/lib/utils"

const SWATCHES: { value: string; label: string; href: string }[] = [
  { value: "", label: "Original", href: DEFAULT_FAVICON_HREF },
  ...Object.entries(FAVICON_COLORS).map(([name, hex]) => ({
    value: name,
    label: name.charAt(0).toUpperCase() + name.slice(1),
    href: duckFaviconDataUri(hex),
  })),
]

// Shows the config key during search so matches on `config.toml` keys explain themselves.
function footerNotes(d: SettingDescriptor, words: string[], meta: ReturnType<typeof rowMeta>): NoteLine[] {
  return [
    ...(words.length > 0 ? [{ setting: d, lit: words }] : []),
    {
      words: meta.map((part, i) => (
        <Fragment key={part.text}>
          {i > 0 ? " · " : null}
          <MatchHighlight text={part.text} ranges={part.searched ? matchCharRanges(part.text, words) : []} />
        </Fragment>
      )),
    },
  ]
}

function FaviconControl({
  field,
  value,
  onChange,
  disabled,
}: {
  field: FieldWiring
  value: string
  onChange: (v: string) => void
  disabled: boolean
}) {
  // Columns as wide as a `size-10` swatch, so the row ends at its last swatch.
  return (
    <div role="group" {...field} className="grid grid-cols-[repeat(5,2.5rem)] gap-2">
      {SWATCHES.map((swatch) => {
        const selected = swatch.value === value
        return (
          <SimpleTooltip key={swatch.value || "original"} content={swatch.label}>
            <button
              type="button"
              aria-label={swatch.label}
              aria-pressed={selected}
              disabled={disabled}
              onClick={() => onChange(swatch.value)}
              className={cn(
                "relative flex size-10 shrink-0 items-center justify-center rounded-lg border bg-muted/40 p-1.5 transition-colors hover:bg-muted disabled:opacity-50",
                selected ? "border-ring ring-3 ring-ring/50" : "border-input",
              )}
            >
              <img src={swatch.href} alt="" className="size-full object-contain" />
              {selected && (
                <span className="absolute -top-1.5 -right-1.5 flex size-4 items-center justify-center rounded-full bg-primary text-primary-foreground">
                  <Check className="size-3" />
                </span>
              )}
            </button>
          </SimpleTooltip>
        )
      })}
    </div>
  )
}

// An out-of-range configured value degrades to the documented default instead
// (`clampTerminalFontSize`); a number typed here is brought to the nearer bound.
function clampToControl(n: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, n))
}

// Clamps on blur or Save rather than per keystroke so multi-digit input (e.g.
// typing 16 with min 8) can pass through intermediate out-of-range values.
function NumberControl({
  field,
  min,
  max,
  unit,
  value,
  onChange,
  disabled,
}: {
  field: TextBoxWiring
  min: number
  max: number
  unit?: string
  value: number
  /** `typed` is the out-of-range number a clamp on leaving the field replaced. */
  onChange: (v: number, typed?: number) => void
  disabled: boolean
}) {
  const [text, setText] = useState(String(value))
  const [prevValue, setPrevValue] = useState(value)
  if (value !== prevValue) {
    setPrevValue(value)
    setText(String(value))
  }

  return (
    <div className="flex items-center gap-2">
    <Input
      {...field}
      type="number"
      min={min}
      max={max}
      value={text}
      disabled={disabled}
      className="w-24"
      onChange={(e) => {
        const raw = e.target.value
        setText(raw)
        if (raw.trim() === "") return
        const parsed = Number(raw)
        if (!Number.isFinite(parsed)) return
        onChange(parsed)
      }}
      onBlur={() => {
        if (text.trim() === "") {
          setText(String(value))
          return
        }
        const inRange = clampToControl(value, min, max)
        if (inRange !== value) onChange(inRange, value)
      }}
    />
    {unit ? <span className="text-xs text-muted-foreground">{unit}</span> : null}
    </div>
  )
}

// Clamps on Save in case a numeric input was submitted without blurring first.
function inControlRange(d: SettingDescriptor, v: SettingValue): SettingValue {
  return d.control.kind === "number" && typeof v === "number"
    ? clampToControl(v, d.control.min, d.control.max)
    : v
}

function broughtIntoRangeSentence(
  d: SettingDescriptor,
  value: SettingValue,
  typed: SettingValue,
  saved: boolean,
): string {
  const unit = d.control.kind === "number" && d.control.unit ? ` ${d.control.unit}` : ""
  const range =
    d.control.kind === "number" ? `: it goes from ${d.control.min} to ${d.control.max}` : ""
  const verb = saved ? "was saved as" : "stays"
  return `${d.label} ${verb} ${String(value)}${unit}, not ${String(typed)}${range}.`
}

// Builds the Save toast for `settings` writes, clamped numbers, and no-op rows;
// other write targets emit their own server status on the wire.
function saveConfirmation(
  saved: readonly SettingDescriptor[],
  broughtIn: readonly { d: SettingDescriptor; value: SettingValue; typed: SettingValue }[],
  already: readonly SettingDescriptor[],
): string | null {
  const quiet = saved.filter((d) => d.writeTarget === "settings")
  const plain = quiet.filter((d) => !broughtIn.some((b) => b.d.key === d.key))
  const parts: string[] = []
  if (plain.length > 0) parts.push(`Saved ${joinWords(plain.map((d) => d.label))}.`)
  for (const { d, value, typed } of broughtIn) {
    parts.push(broughtIntoRangeSentence(d, value, typed, saved.includes(d)))
  }
  if (already.length > 0) {
    parts.push(
      already.length === 1
        ? `${already[0].label} was already set that way, so it was not saved again.`
        : `${joinWords(already.map((d) => d.label))} were already set that way, so they were not saved again.`,
    )
  }
  if (quiet.some((d) => d.surface !== "tui")) {
    parts.push("Every connected browser picks up the change now.")
  }
  const inTerminalApp = quiet.filter((d) => d.surface === "tui" || d.surface === "both")
  const live = inTerminalApp.filter((d) => d.liveInTerminalApp)
  const later = inTerminalApp.filter((d) => !d.liveInTerminalApp)
  if (later.length === 0 && live.length > 0) {
    parts.push("A running terminal app applies it now too.")
  } else if (later.length > 0 && live.length > 0) {
    parts.push(
      `A running terminal app applies ${joinWords(live.map((d) => d.label))} now, and the rest after its next config reload or restart.`,
    )
  } else if (later.length > 0) {
    parts.push("A running terminal app applies it after its next config reload or restart.")
  }
  return parts.length > 0 ? parts.join(" ") : null
}

function SettingControl({
  d,
  field,
  value,
  onChange,
  disabled,
  availableProviders,
}: {
  d: SettingDescriptor
  field: FieldWiring
  value: SettingValue
  onChange: (v: SettingValue, typed?: number) => void
  disabled: boolean
  availableProviders: string[]
}) {
  switch (d.control.kind) {
    case "bool":
      return (
        <Switch
          {...field}
          checked={value as boolean}
          onCheckedChange={(v) => onChange(v)}
          disabled={disabled}
        />
      )
    case "number":
      return (
        <NumberControl
          field={field}
          min={d.control.min}
          max={d.control.max}
          unit={d.control.unit}
          value={value as number}
          disabled={disabled}
          onChange={onChange}
        />
      )
    case "enum":
      return (
        <Select
          value={value as string}
          onValueChange={(v) => onChange(v as string)}
          disabled={disabled}
        >
          <SelectTrigger {...field}>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {d.control.options.map((o) => (
              <SelectItem key={o.value} value={o.value}>
                {o.label}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      )
    case "enum-dynamic": {
      // Only "available_providers" exists as a dynamic source today.
      const options = availableProviders
      return (
        <Select
          value={value as string}
          onValueChange={(v) => onChange(v as string)}
          disabled={disabled}
        >
          <ProviderRowTip provider={value as string}>
            <SelectTrigger {...field}>
              <SelectValue>
                {(v: string) => <ProviderName provider={v} within />}
              </SelectValue>
            </SelectTrigger>
          </ProviderRowTip>
          <SelectContent>
            {options.map((p) => (
              <ProviderRowTip key={p} provider={p}>
                <SelectItem value={p}>
                  <ProviderName provider={p} within />
                </SelectItem>
              </ProviderRowTip>
            ))}
          </SelectContent>
        </Select>
      )
    }
    case "text":
      return (
        <Input
          {...field}
          value={value as string}
          maxLength={d.control.maxLen}
          placeholder={String(d.default)}
          disabled={disabled}
          className="w-full md:w-56"
          onChange={(e) => onChange(e.target.value)}
        />
      )
    case "favicon":
      return (
        <FaviconControl
          field={field}
          value={value as string}
          onChange={onChange}
          disabled={disabled}
        />
      )
    case "password":
      // Rendered by `PasswordSettingRow`, never through the generic row.
      return null
  }
}

// Per-browser permission prompt, not a SettingDescriptor because it writes no config.
const NOTIFICATION_PERMISSION_TEXT = {
  title: "Browser permission",
  body: "This browser hasn’t granted dux permission to show notifications yet, so the setting above can’t do anything. dux never asks on its own, so grant it here when you want it.",
  action: "Enable browser notifications",
}

function initialNotificationPermission(): NotificationPermission {
  return typeof Notification !== "undefined" ? Notification.permission : "denied"
}

function notificationPermissionShown(
  enabledInConfig: boolean,
  permission: NotificationPermission,
): boolean {
  return enabledInConfig && typeof Notification !== "undefined" && permission === "default"
}

function NotificationPermissionRow({
  setPermission,
  words,
}: {
  setPermission: (p: NotificationPermission) => void
  words: string[]
}) {
  const lit = (text: string) => (
    <MatchHighlight text={text} ranges={matchCharRanges(text, words)} />
  )

  const request = async () => {
    try {
      const result = await Notification.requestPermission()
      setPermission(result)
      if (result === "granted") {
        notifySuccess("Browser notifications enabled for dux.")
      } else {
        notifyInfo("Browser notifications were not granted.")
      }
    } catch {
      notifyError("Could not request notification permission.")
    }
  }

  return (
    <div className="flex flex-col gap-2 border-b py-3 md:flex-row md:items-start md:justify-between md:gap-6">
      <div className="flex flex-col gap-1">
        <span className="text-sm font-medium">{lit(NOTIFICATION_PERMISSION_TEXT.title)}</span>
        <p className="text-xs text-muted-foreground">{lit(NOTIFICATION_PERMISSION_TEXT.body)}</p>
      </div>
      <div className="shrink-0 md:pt-0.5">
        <ActionButton purpose="standard" size="sm" onClick={() => void request()}>
          {NOTIFICATION_PERMISSION_TEXT.action}
        </ActionButton>
      </div>
    </div>
  )
}

// An action, not a SettingDescriptor, because it writes no config.
const HINTS_RESET_TEXT = {
  body: "dux counts how often each hint toast was shown. Start the counts over to see every hint again.",
  action: "Show hints again",
}

/** What starting the counts over means under `limit`, the number in force. A
 * number typed in the form and not saved yet is not in force, so it is told apart. */
function hintsResetConfirmation(limit: number, unsavedEdit: boolean): string {
  const unsaved = unsavedEdit
    ? " The number changed above is not saved yet, so it counts only after Save."
    : ""
  if (limit === 0) {
    return `The hint counts start over, but hint toasts stay off while Hint toasts is set to 0.${unsaved}`
  }
  if (limit === 1) return `Every hint toast will show again, once each.${unsaved}`
  return `Every hint toast will show again, up to ${limit} times each, except the theater pill's grip hint, which shows once.${unsaved}`
}

function HintsResetRow({
  limit,
  unsavedEdit,
  words,
}: {
  limit: number
  unsavedEdit: boolean
  words: string[]
}) {
  const lit = (text: string) => (
    <MatchHighlight text={text} ranges={matchCharRanges(text, words)} />
  )

  const reset = async () => {
    try {
      await hintsApi.reset()
    } catch (e) {
      notifyError(
        `Could not start the hint counts over: ${e instanceof Error ? e.message : String(e)} Try again.`,
      )
      return
    }
    forgetHintsAskedThisPage()
    notifySuccess(hintsResetConfirmation(limit, unsavedEdit))
  }

  return (
    <div className="border-b py-3">
      <FormGroup
        layout="side"
        control="named"
        spokenName={HINTS_RESET_TEXT.action}
        width="compact"
        help={lit(HINTS_RESET_TEXT.body)}
      >
        {(field) => (
          <ActionButton purpose="standard" size="sm" onClick={() => void reset()} {...field}>
            {HINTS_RESET_TEXT.action}
          </ActionButton>
        )}
      </FormGroup>
    </div>
  )
}

function SettingRow({
  d,
  value,
  onChange,
  onReset,
  onUndo,
  changed,
  saved,
  savedMoved,
  meta,
  disabled,
  lock,
  availableProviders,
  words,
  rowRef,
}: {
  d: SettingDescriptor
  value: SettingValue
  onChange: (v: SettingValue, typed?: number) => void
  onReset: () => void
  onUndo: () => void
  /** The draft differs from the documented default: a dot and a reset. */
  changed: boolean
  /** The saved value while the draft differs from it, else null. */
  saved: SettingValue | null
  /** The saved value is no longer the one the edit was made over. */
  savedMoved: boolean
  meta: ReturnType<typeof rowMeta>
  disabled: boolean
  /** The sentence saying why this run cannot change the row, or null. */
  lock: string | null
  availableProviders: string[]
  /** The search's words, lit wherever they occur; empty when not searching. */
  words: string[]
  rowRef: (el: HTMLDivElement | null) => void
}) {
  const zero = zeroText(d)
  // On a phone a value goes under its help text, so the help keeps the full
  // width; a switch is narrow enough to stay beside its label.
  const wide = d.control.kind !== "bool"
  const notes: NoteLine[] = [
    { words: zero ? <MatchHighlight text={zero} ranges={matchCharRanges(zero, words)} /> : null },
    saved === null
      ? { words: null }
      : savedMoved
        ? {
            words: `Not saved yet. The saved value changed to ${valueText(d, saved)} since this edit was made.`,
            tone: "warning",
          }
        : { words: `Not saved yet. Saved: ${valueText(d, saved)}` },
    ...footerNotes(d, words, meta),
  ]
  return (
    <div ref={rowRef} data-setting-row={d.key} className="border-b py-3">
      <FormGroup
        layout="side"
        width={wide ? "wide" : "compact"}
        control={d.control.kind === "favicon" ? "group" : d.control.kind === "text" || d.control.kind === "number" ? "single" : "named"}
        label={<MatchHighlight text={d.label} ranges={matchCharRanges(d.label, words)} />}
        changed={changed ? "Changed from default:" : null}
        help={renderInlineCode(lock ?? d.description, words)}
        notes={notes}
        before={
          <>
            {changed ? (
              <SimpleTooltip content="Reset to default">
                <ActionButton
                  purpose="quiet"
                  icon={RotateCcw}
                  iconOnly
                  data-reset
                  disabled={disabled}
                  onClick={onReset}
                >
                  {`Reset ${d.label} to ${defaultValueText(d)}`}
                </ActionButton>
              </SimpleTooltip>
            ) : null}
            {saved !== null ? (
              <SimpleTooltip content="Put back the saved value">
                <ActionButton
                  purpose="quiet"
                  icon={Undo2}
                  iconOnly
                  data-undo
                  disabled={disabled}
                  onClick={onUndo}
                >
                  {`Put ${d.label} back to its saved value, ${valueText(d, saved)}`}
                </ActionButton>
              </SimpleTooltip>
            ) : null}
          </>
        }
      >
        {(field) => (
          <SettingControl
            d={d}
            field={field}
            value={value}
            onChange={onChange}
            disabled={disabled}
            availableProviders={availableProviders}
          />
        )}
      </FormGroup>
    </div>
  )
}

const EMPTY_PASSWORD_DRAFT: PasswordDraft = { current: "", next: "", confirm: "" }

interface StrengthReading {
  /** The meter's reading, or null while it is computed or when it failed. */
  strength: Strength | null
  /** The dictionaries did not load, so there is no reading to show. */
  failed: boolean
  retry: () => void
}

// Advisory password-strength reading; keyed by password and attempt so stale
// async results from earlier keystrokes are discarded.
function usePasswordStrength(password: string): StrengthReading {
  const [reading, setReading] = useState<{
    password: string
    attempt: number
    strength: Strength | null
  } | null>(null)
  const [attempt, setAttempt] = useState(0)
  useEffect(() => {
    if (password === "") return
    let live = true
    estimateStrength(password).then(
      (strength) => {
        if (live) setReading({ password, attempt, strength })
      },
      () => {
        if (live) setReading({ password, attempt, strength: null })
      },
    )
    return () => {
      live = false
    }
  }, [password, attempt])
  const current = reading !== null && reading.password === password && reading.attempt === attempt
  return {
    strength: current ? reading.strength : null,
    failed: current && reading.strength === null,
    retry: () => setAttempt((n) => n + 1),
  }
}

function StrengthMeter({ strength, minScore }: { strength: Strength; minScore: number }) {
  const below = strength.score < minScore
  return (
    <div className="flex flex-col gap-1">
      <div
        role="meter"
        aria-label="Password strength"
        aria-valuemin={0}
        aria-valuemax={4}
        aria-valuenow={strength.score}
        aria-valuetext={strength.label}
        className="flex gap-1"
      >
        {[0, 1, 2, 3, 4].map((i) => (
          <span
            key={i}
            className={cn(
              "h-1.5 flex-1 rounded-full",
              i <= strength.score ? (below ? "bg-destructive" : "bg-primary") : "bg-muted",
            )}
          />
        ))}
      </div>
      <p className="text-xs text-muted-foreground">
        Strength: <span className={cn("font-medium", below && "text-destructive")}>{strength.label}</span>
        {below
          ? `, below the ${STRENGTH_LABELS[Math.min(4, minScore)]} this dux asks for, so it will probably refuse it`
          : ""}
      </p>
      {strength.hint ? <p className="text-xs text-muted-foreground">{strength.hint}</p> : null}
    </div>
  )
}

const PASSWORD_FIELD_CLASS = "w-full md:w-64"

function PasswordField({
  label,
  value,
  autoComplete,
  disabled,
  onChange,
}: {
  label: string
  value: string
  autoComplete: string
  disabled: boolean
  onChange: (v: string) => void
}) {
  return (
    <FormGroup layout="stacked" density="compact" control="single" label={label}>
      {(field) => (
        <Input
          {...field}
          type="password"
          autoComplete={autoComplete}
          value={value}
          disabled={disabled}
          className={PASSWORD_FIELD_CLASS}
          onChange={(e) => onChange(e.target.value)}
        />
      )}
    </FormGroup>
  )
}

function passwordNote(status: AuthStatus | null): string {
  if (status === null) {
    return "dux could not read its sign-in status, so the password cannot be changed from here right now. Close Preferences and open it again to ask once more."
  }
  if (status.password_set || status.can_set_first_password) {
    const mins = passwordMinimums(status)
    return `At least ${mins.length} characters. The meter shows how hard it is to guess; dux asks for ${STRENGTH_LABELS[Math.min(4, mins.score)]} or better and says so if it refuses. Leave these empty to keep the current password.`
  }
  return firstPasswordUnavailable(status.required_reason)
}

// `ownWording` marks dux's own fixed refusals whose backticks render as chips;
// external/server messages render verbatim.
interface PasswordError {
  message: string
  ownWording: boolean
}

function PasswordSettingRow({
  d,
  status,
  draft,
  onDraft,
  reading,
  error,
  disabled,
  words,
  meta,
}: {
  d: SettingDescriptor
  status: AuthStatus | null
  draft: PasswordDraft
  onDraft: (next: PasswordDraft) => void
  reading: StrengthReading
  error: PasswordError | null
  disabled: boolean
  words: string[]
  meta: ReturnType<typeof rowMeta>
}) {
  const editable =
    status !== null && (status.password_set || status.can_set_first_password)
  const mins = status ? passwordMinimums(status) : null
  return (
    <div data-setting-row={d.key} className="border-b py-3">
      <FormSection
        title={<MatchHighlight text={d.label} ranges={matchCharRanges(d.label, words)} />}
        help={renderInlineCode(d.description, words)}
        notes={[{ words: renderInlineCode(passwordNote(status), words) }, ...footerNotes(d, words, meta)]}
        errorAnnounce="alert"
        error={error === null ? null : error.ownWording ? renderInlineCode(error.message) : error.message}
      >
        {editable && mins ? (
          <>
            {status.password_set ? (
              <PasswordField
                label="Current password"
                value={draft.current}
                autoComplete="current-password"
                disabled={disabled}
                onChange={(current) => onDraft({ ...draft, current })}
              />
            ) : null}
            <PasswordField
              label="New password"
              value={draft.next}
              autoComplete="new-password"
              disabled={disabled}
              onChange={(next) => onDraft({ ...draft, next })}
            />
            {draft.next !== "" && reading.strength !== null ? (
              <div className="md:w-64">
                <StrengthMeter strength={reading.strength} minScore={mins.score} />
              </div>
            ) : null}
            {draft.next !== "" && reading.failed ? (
              <div className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
                <span>The strength meter did not load. Save still works.</span>
                <ActionButton purpose="standard" size="sm" onClick={reading.retry}>
                  Load the strength meter again
                </ActionButton>
              </div>
            ) : null}
            <PasswordField
              label="New password again"
              value={draft.confirm}
              autoComplete="new-password"
              disabled={disabled}
              onChange={(confirm) => onDraft({ ...draft, confirm })}
            />
          </>
        ) : null}
      </FormSection>
    </div>
  )
}

// Setting keys attempted by `persist`, split by outcome (failures notify inline):
// written, taken and still being written (dux tells how that ends), or not saved.
interface PersistResult {
  saved: string[]
  writing: string[]
  failed: string[]
}

const DONE: Taken = { kind: "done" }

// Identity, changes-pane, and GitHub emit engine status; Tailscale notifies
// from its reply below, while `settings` is quiet on the web and confirmed by Save.
async function persist(
  entries: [SettingDescriptor, SettingValue][],
  originalOf: (d: SettingDescriptor) => SettingValue,
): Promise<PersistResult> {
  const { identity, settings, changesPane, github, tailscale } = buildWrites(
    entries,
    originalOf,
  )
  const writes = new Map<SettingDescriptor["writeTarget"], Promise<Taken | null>>()
  if (identity) writes.set("identity", setInstanceIdentity(identity))
  if (settings) writes.set("settings", saveSettings(settings))
  if (changesPane !== null) writes.set("changesPane", setChangesPaneVisibility(changesPane))
  // `github` is non-null ONLY when the row changed, which is what makes it safe
  // to drive a read-and-flip endpoint from an explicit-value UI.
  if (github !== null) writes.set("github", toggleGithubIntegration())
  // The one row whose reply is a sentence rather than a status code, raised even
  // on success: saved and "the listener went away" are different outcomes.
  if (tailscale !== null) {
    const mode = tailscale
    writes.set(
      "tailscale",
      configApi
        .setTailscaleMode(mode)
        .then((reply) => {
          const said = wireProse(reply.message, reply.segments)
          if (reply.warning) notifyWarning(said)
          else notifyInfo(said)
          return DONE
        })
        .catch((e) => {
          notifyError(
            e instanceof Error
              ? e.message
              : "Could not change the Tailscale mode.",
          )
          return null
        }),
    )
  }
  const targets = [...writes.keys()]
  const outcomes = await Promise.all(writes.values())
  const taken = new Map(targets.map((target, i) => [target, outcomes[i]]))
  const result: PersistResult = { saved: [], writing: [], failed: [] }
  for (const [d, value] of entries) {
    if (d.writeTarget === "password" || sameValue(d, value, originalOf(d))) continue
    const outcome = taken.get(d.writeTarget)
    const end = !outcome ? "failed" : outcome.kind === "done" ? "saved" : "writing"
    result[end].push(d.key)
  }
  return result
}


function TopicNav({
  view,
  changedCount,
  topicHasChanges,
  dim,
  phone,
  navEls,
  onPick,
}: {
  /** The view on screen, or null while a search replaces it. */
  view: View | null
  changedCount: number
  topicHasChanges: (topic: SettingTopic) => boolean
  dim: boolean
  phone: boolean
  navEls: RefObject<Map<View, HTMLButtonElement>>
  onPick: (view: View) => void
}) {
  function handleKeyDown(event: KeyboardEvent<HTMLElement>) {
    const items = [...event.currentTarget.querySelectorAll<HTMLButtonElement>("[data-topic]")]
    const at = items.findIndex((item) => item === document.activeElement)
    const next =
      event.key === "ArrowDown"
        ? items[Math.min(at + 1, items.length - 1)]
        : event.key === "ArrowUp"
          ? items[Math.max(at - 1, 0)]
          : event.key === "Home"
            ? items[0]
            : event.key === "End"
              ? items[items.length - 1]
              : undefined
    if (next === undefined) return
    event.preventDefault()
    next.focus()
  }

  const item = (id: View, label: string, Icon: LucideIcon, count: number, dot: boolean) => (
    <button
      key={id}
      type="button"
      data-topic={id}
      ref={(el) => {
        if (el) navEls.current.set(id, el)
        else navEls.current.delete(id)
      }}
      aria-current={view === id ? "page" : undefined}
      onClick={() => onPick(id)}
      className={cn(
        "flex w-full shrink-0 items-center gap-2 rounded-md border border-transparent px-2 text-sm text-muted-foreground transition-colors hover:bg-muted/60 hover:text-foreground",
        FOCUS_RING,
        phone ? "h-12" : "h-8 pointer-coarse:h-10",
        view === id && "bg-muted font-medium text-foreground hover:bg-muted",
      )}
    >
      <Icon aria-hidden className="size-4 shrink-0" />
      <span className="min-w-0 flex-1 truncate text-left">{label}</span>
      {dot ? (
        <>
          <span aria-hidden className="size-1.5 shrink-0 rounded-full bg-primary" />
          <span className="sr-only">, some changed from default</span>
        </>
      ) : null}
      <span aria-hidden className="text-xs text-muted-foreground tabular-nums">
        {count}
      </span>
      <span className="sr-only">, {settingsLabel(count)}</span>
      {phone ? <ChevronRight aria-hidden className="size-4 shrink-0 text-muted-foreground" /> : null}
    </button>
  )

  return (
    <nav
      aria-label="Preferences topics"
      onKeyDown={handleKeyDown}
      className={cn("flex flex-col gap-0.5", dim && "opacity-50")}
    >
      {item("changed", CHANGED_LABEL, CircleDot, changedCount, false)}
      <div aria-hidden className="my-1.5 h-px shrink-0 bg-border" />
      {SETTING_TOPICS.map((t) =>
        item(t.id, t.label, TOPIC_ICON[t.id], topicSettings(t.id).length, topicHasChanges(t.id)),
      )}
    </nav>
  )
}

function PreferencesForm({ open, onClosed }: { open: boolean; onClosed: () => void }) {
  const phone = useIsMobile()
  // One persist at a time: the ref gates re-entry synchronously, and the state
  // makes the modal busy, so no way out orphans a write.
  const savingRef = useRef(false)
  const [saving, setSaving] = useState(false)
  // Set by Close while saving: the persist carries on, its answers are told
  // in notices, and it closes nothing.
  const left = useRef(false)
  const dux = useDux()
  const { bootstrap } = dux
  const [start] = useState(() => ({
    topic: dux.customizeWebappTopic ?? null,
    draft: dux.customizeWebappDraft ?? { values: {}, saved: {} },
  }))
  // Only fields touched in this opening; untouched rows track live bootstrap so
  // another client's changes are not overwritten on Save.
  const [overrides, setOverrides] = useState<Record<string, SettingValue>>(start.draft.values)
  // Baseline saved value at edit time, used to detect external changes before Save.
  const [editedOver, setEditedOver] = useState<Record<string, SettingValue>>(start.draft.saved)
  // Rows a write from this dialog has saved, with the bootstrap they were
  // written over. The written value is the saved one until a bootstrap arrives.
  const [written, setWritten] = useState<
    Record<string, { value: SettingValue; over: typeof bootstrap }>
  >({})
  const [partialSave, setPartialSave] = useState<PersistResult | null>(null)
  // Password edits stay out of generic overrides; they write only via the password endpoint.
  const authPhase = useAuthPhase()
  const authStatus = authPhase.kind === "open" ? authPhase.status : null
  const [passwordDraft, setPasswordDraft] = useState<PasswordDraft>(EMPTY_PASSWORD_DRAFT)
  const [passwordError, setPasswordError] = useState<PasswordError | null>(null)
  const strengthReading = usePasswordStrength(passwordDraft.next)
  // Refreshes auth status on open in case a password changed outside this browser.
  useEffect(() => {
    void refreshAuthStatus()
  }, [])

  const [query, setQuery] = useState("")
  const words = searchWords(query)
  const searching = words.length > 0
  const [view, setView] = useState<View>(start.topic ?? "look")
  const [step, setStep] = useState<"topics" | "topic">(start.topic ? "topic" : "topics")
  // The rows a confirmed "Reset all" puts back, frozen while its confirm is up.
  const [resetAll, setResetAll] = useState<{ keys: string[]; names: string[] } | null>(null)
  const [notificationPermission, setNotificationPermission] = useState(
    initialNotificationPermission,
  )

  const coarsePointer = useIsCoarsePointer()
  const searchRef = useRef<HTMLInputElement | null>(null)
  const backRef = useRef<HTMLButtonElement | null>(null)
  const navEls = useRef(new Map<View, HTMLButtonElement>())
  const rowEls = useRef(new Map<string, HTMLDivElement>())
  // Target row and preferred selector for restoring focus after reset/undo unmounts its button.
  const focusAfter = useRef<{ key: string; prefer: string } | null>(null)
  // Whether the phone's topics are on screen again after a topic was left.
  const leftTopic = useRef(false)
  // Set by a confirmed "Reset all", for the confirm's close to read.
  const resetAllDone = useRef(false)

  const showPasswordError = (message: string, ownWording = false) => {
    if (left.current) {
      notifyError(ownWording ? inlineCodeProse(message) : message)
      return
    }
    setPasswordError({ message, ownWording })
    setQuery("")
    setView("network")
    if (phone) setStep("topic")
  }

  // The pre-touch baseline for a row. Any field the store tracks an optimistic
  // override for must read the override-aware selector rather than raw bootstrap:
  // the rule is override-awareness, not `writeTarget`.
  const originalIn = (d: SettingDescriptor, b: typeof bootstrap): SettingValue => {
    const saved = written[d.key]
    if (saved !== undefined && saved.over === b) return saved.value
    if (d.writeTarget === "changesPane") return changesPaneVisible(dux)
    if (d.key === "ui.mobile_accessory_bar") return mobileAccessoryBarVisible(dux)
    return b ? d.read(b) : d.default
  }
  const originalOf = (d: SettingDescriptor): SettingValue => originalIn(d, bootstrap)

  const effective = (d: SettingDescriptor): SettingValue => {
    if (d.key in overrides) return overrides[d.key]
    return originalOf(d)
  }

  // A row edited, reset or put back stays in the Changed view or the search
  // results it was in until that list is left.
  const listScope = searching ? `search ${query}` : view
  const [kept, setKept] = useState<{ scope: string; keys: string[] }>({ scope: "", keys: [] })
  const keptHere = kept.scope === listScope ? kept.keys : []
  const keep = (keys: string[]) =>
    setKept((k) => ({
      scope: listScope,
      keys: [...(k.scope === listScope ? k.keys : []), ...keys],
    }))

  // The number a field held before leaving it brought it into range, by key,
  // for Save to say what it saved in its place.
  const typedOutOfRange = useRef<Record<string, number>>({})
  const setOverride = (d: SettingDescriptor, value: SettingValue, typed?: number) => {
    if (typed === undefined) delete typedOutOfRange.current[d.key]
    else typedOutOfRange.current[d.key] = typed
    setOverrides((o) => ({ ...o, [d.key]: value }))
    setEditedOver((e) => ({ ...e, [d.key]: originalOf(d) }))
    keep([d.key])
  }
  const dropOverrides = (keys: string[]) => {
    const drop = (o: Record<string, SettingValue>) =>
      Object.fromEntries(Object.entries(o).filter(([k]) => !keys.includes(k)))
    setOverrides(drop)
    setEditedOver(drop)
  }

  // Runtime lock message; locked rows remain editable so values save for the next run.
  const lockOn = (d: SettingDescriptor): string | null =>
    bootstrap ? (d.lockedBy?.(bootstrap) ?? null) : null

  const descriptors = allSettingDescriptors()
  const resettable = (d: SettingDescriptor) =>
    d.writeTarget !== "password" &&
    (d.key in overrides || bootstrap === null || d.published?.(bootstrap) !== false)
  const differs = (d: SettingDescriptor) =>
    resettable(d) && !sameValue(d, effective(d), d.default)
  const changedSettings = descriptors.filter(differs)
  // A row reset here stays in the Changed list until it is saved, so the
  // reset can be seen and undone where it was made.
  const changedList = descriptors.filter(
    (d) =>
      differs(d) ||
      (resettable(d) && !sameValue(d, originalOf(d), d.default)) ||
      keptHere.includes(d.key),
  )
  const unsaved = (d: SettingDescriptor) =>
    d.writeTarget !== "password" &&
    d.key in overrides &&
    !sameValue(d, overrides[d.key], originalOf(d))
  const unsavedSettings = descriptors.filter(unsaved)
  const passwordTyped =
    passwordDraft.current !== "" || passwordDraft.next !== "" || passwordDraft.confirm !== ""
  const unsavedCount = unsavedSettings.length + (passwordTyped ? 1 : 0)

  useEffect(() => {
    const after = focusAfter.current
    if (after === null) return
    focusAfter.current = null
    const row = rowEls.current.get(after.key)
    ;(
      row?.querySelector<HTMLElement>(after.prefer) ??
      row?.querySelector<HTMLElement>(
        '[data-form-control] :is(button, input, [role="switch"], [role="combobox"])',
      )
    )?.focus()
  })

  // Runs after other writes because a password change signs every browser out.
  const savePassword = async (write: { current?: string; next: string }): Promise<boolean> => {
    const answer = await changePassword(write)
    switch (answer.kind) {
      case "ok":
        setPasswordDraft(EMPTY_PASSWORD_DRAFT)
        setPasswordError(null)
        notifySuccess(
          write.current === undefined
            ? "Password set. Browsers that reach dux from where it applies now have to sign in with it."
            : "Password changed. Every browser was signed out and signs in again with the new one.",
        )
        return true
      case "stored_not_in_force":
        // Drafts clear because the password was written, but reload failed so the old
        // one still applies; sticky warning because the user must fix config.toml.
        setPasswordDraft(EMPTY_PASSWORD_DRAFT)
        setPasswordError(null)
        notifyWarning(storedNotInForceSentence(answer.message), { sticky: true })
        return false
      case "refused":
        showPasswordError(answer.message, answer.ownWording === true)
        return false
      case "signed_out":
        reportUnauthorized()
        return false
      case "unreachable":
        showPasswordError(
          answer.timedOut
            ? "dux did not answer in time, so the password may not have changed. Check by signing in again, or try once more."
            : "Could not reach dux, so the password was not changed. Try again.",
        )
        return false
    }
  }

  const save = async () => {
    if (savingRef.current) return
    // Refuse to write before the config is loaded: the form seeds from `bootstrap`,
    // so a null one would persist fallback defaults over the real configuration.
    if (!bootstrap) {
      notifyError("Instance settings aren't loaded yet, try again in a moment.")
      return
    }
    // Validated before other writes so an invalid password leaves nothing half-saved.
    const editable =
      authStatus !== null && (authStatus.password_set || authStatus.can_set_first_password)
    const pw = editable
      ? passwordWrite(passwordDraft, {
          passwordSet: authStatus.password_set,
          mins: passwordMinimums(authStatus),
        })
      : ({ kind: "none" } as const)
    if (pw.kind === "invalid") {
      showPasswordError(pw.message)
      return
    }
    setPasswordError(null)
    setPartialSave(null)
    savingRef.current = true
    setSaving(true)
    try {
      const touched: [SettingDescriptor, SettingValue][] = descriptors
        .filter((d) => d.key in overrides)
        .map((d) => [d, inControlRange(d, overrides[d.key])])
      const broughtIn = touched.flatMap(([d, value]) => {
        const typed =
          value !== overrides[d.key] ? overrides[d.key] : typedOutOfRange.current[d.key]
        return typed === undefined ? [] : [{ d, value, typed }]
      })
      // The typed number is kept with the value in range, so a save that
      // fails and is pressed again still says what it brought into range.
      for (const { d, value, typed } of broughtIn) {
        setOverride(d, value, typeof typed === "number" ? typed : undefined)
      }
      // Re-reads current server config so values already matching the server are
      // neither re-sent nor reported as newly saved.
      const over = (await currentBootstrap()) ?? bootstrap
      const savedValue = (d: SettingDescriptor) => originalIn(d, over)
      const already = touched
        .filter(
          ([d, value]) =>
            d.writeTarget !== "password" &&
            !sameValue(d, value, originalOf(d)) &&
            sameValue(d, value, savedValue(d)),
        )
        .map(([d]) => d)
      if (already.length > 0) dropOverrides(already.map((d) => d.key))
      const persisted = await persist(touched, savedValue)
      // A landed write, one dux is still writing included, leaves the draft, so
      // the count and a retry hold only what is still unsaved, and a
      // read-and-flip row is never sent twice.
      const landed = [...persisted.saved, ...persisted.writing]
      if (landed.length > 0) {
        setWritten((w) => ({
          ...w,
          ...Object.fromEntries(
            touched
              .filter(([d]) => landed.includes(d.key))
              .map(([d, value]) => [d.key, { value, over }]),
          ),
        }))
        dropOverrides(landed)
      }
      // Confirms saved rows even on partial failure: they just left the draft, so
      // any clamped-value note for them is reported here while failed rows wait
      // for retry. A row dux is still writing is not called saved: dux's status
      // tells how it ends.
      const confirmation = saveConfirmation(
        descriptors.filter((d) => persisted.saved.includes(d.key)),
        broughtIn.filter(
          ({ d }) =>
            !persisted.writing.includes(d.key) &&
            (persisted.failed.length === 0 || persisted.saved.includes(d.key)),
        ),
        already,
      )
      if (confirmation !== null) {
        if (persisted.saved.length > 0) notifySuccess(confirmation)
        else notifyInfo(confirmation)
      }
      if (persisted.failed.length > 0) {
        if (landed.length > 0) setPartialSave(persisted)
        return
      }
      if (pw.kind === "write") {
        const write =
          pw.current === undefined ? { next: pw.next } : { current: pw.current, next: pw.next }
        if (!(await savePassword(write))) return
        if (!left.current) closeCustomizeWebapp()
        return
      }
      if (landed.length === 0 && broughtIn.length === 0 && already.length === 0) {
        notifyInfo("Nothing to save: no preference was changed.")
      }
      if (!left.current) closeCustomizeWebapp()
    } finally {
      savingRef.current = false
      setSaving(false)
    }
  }

  const resetRow = (d: SettingDescriptor) => {
    setOverride(d, resetValue(d))
    focusAfter.current = { key: d.key, prefer: "[data-undo]" }
  }

  const undoRow = (d: SettingDescriptor) => {
    dropOverrides([d.key])
    keep([d.key])
    focusAfter.current = { key: d.key, prefer: "[data-reset]" }
  }

  const confirmResetAll = () => {
    for (const d of descriptors) {
      if (resetAll?.keys.includes(d.key)) setOverride(d, resetValue(d))
    }
    resetAllDone.current = true
    setResetAll(null)
  }

  const pickView = (next: View) => {
    setQuery("")
    setView(next)
    if (phone) setStep("topic")
  }

  const openConfig = () => {
    closeCustomizeWebapp()
    openConfigEditor()
  }

  const openProviders = () => {
    closeCustomizeWebapp()
    openProvidersDialog()
  }

  const permissionRowShown = (d: SettingDescriptor): boolean =>
    notificationPermissionShown(effective(d) as boolean, notificationPermission)

  // Every other sentence a row shows, so it is searched as well as lit.
  const extraShownText = (d: SettingDescriptor): string[] => {
    if (d.control.kind === "password") return [passwordNote(authStatus)]
    if (d.key === "capabilities.web_notifications" && permissionRowShown(d)) {
      return Object.values(NOTIFICATION_PERMISSION_TEXT)
    }
    if (d.key === "ui.hint_toast_limit") return Object.values(HINTS_RESET_TEXT)
    return []
  }

  const found = searching
    ? descriptors.filter((d) =>
        keptHere.includes(d.key) ||
        rowMatches(settingSearchFields(d, lockOn(d), extraShownText(d)), words),
      )
    : []

  const renderRows = (list: SettingDescriptor[], showTopic: boolean) =>
    list.map((d) => (
      <Fragment key={d.key}>
        {d.control.kind === "password" ? (
          <PasswordSettingRow
            d={d}
            status={authStatus}
            draft={passwordDraft}
            onDraft={(next) => {
              setPasswordDraft(next)
              setPasswordError(null)
            }}
            reading={strengthReading}
            error={passwordError}
            disabled={saving}
            words={words}
            meta={rowMeta(d, false, showTopic)}
          />
        ) : (
          <SettingRow
            d={d}
            value={effective(d)}
            onChange={(v, typed) => setOverride(d, v, typed)}
            onReset={() => resetRow(d)}
            onUndo={() => undoRow(d)}
            changed={differs(d)}
            saved={unsaved(d) ? originalOf(d) : null}
            savedMoved={
              unsaved(d) && d.key in editedOver && !sameValue(d, editedOver[d.key], originalOf(d))
            }
            meta={rowMeta(d, differs(d), showTopic)}
            disabled={saving}
            lock={lockOn(d)}
            availableProviders={bootstrap?.available_providers ?? []}
            words={words}
            rowRef={(el) => {
              if (el) rowEls.current.set(d.key, el)
              else rowEls.current.delete(d.key)
            }}
          />
        )}
        {d.key === "capabilities.web_notifications" && permissionRowShown(d) ? (
          <NotificationPermissionRow setPermission={setNotificationPermission} words={words} />
        ) : null}
        {d.key === "ui.hint_toast_limit" ? (
          <HintsResetRow
            limit={Number(originalOf(d))}
            unsavedEdit={unsaved(d)}
            words={words}
          />
        ) : null}
      </Fragment>
    ))

  const headingClass = "text-base font-medium"

  const searchResults =
    found.length === 0 ? (
      <EmptyState
        size="page"
        announce
        icon={<ZoomOut />}
        title={
          <>
            No settings match <InlineCode>{query.trim()}</InlineCode>.
          </>
        }
        description={
          <>
            This dialog holds the everyday settings. Everything else in{" "}
            <InlineCode>config.toml</InlineCode> is in the app menu, under{" "}
            <span className="font-medium text-foreground">{EDIT_CONFIG_TITLE}</span>
          </>
        }
      />
    ) : (
      <>
        <p className={phone ? "pt-1 text-xs text-muted-foreground" : headingClass}>
          {settingsLabel(found.length)} {found.length === 1 ? "matches" : "match"}{" "}
          <InlineCode>{query.trim()}</InlineCode>
        </p>
        {renderRows(found, true)}
      </>
    )

  const resetAllButton =
    changedSettings.length > 0 ? (
      <ActionButton
        purpose="standard"
        icon={RotateCcw}
        disabled={saving}
        onClick={() =>
          setResetAll({
            keys: changedSettings.map((d) => d.key),
            names: changedSettings.map((d) => d.label),
          })
        }
      >
        {changedSettings.length === 1 ? "Reset 1 setting…" : `Reset all ${changedSettings.length}…`}
      </ActionButton>
    ) : null

  const changedEmpty = (
    <EmptyState
      size="page"
      icon={<CircleCheck />}
      title="Everything is at its default"
      description="Nothing here differs from what dux ships with. Settings you change show up in this list, each with its own reset."
    />
  )

  // Omitted on phones where the modal title already names the view.
  const heading = (text: string) => (phone ? null : <h3 className={headingClass}>{text}</h3>)

  const viewBody =
    view === "changed" ? (
      changedList.length === 0 ? (
        changedEmpty
      ) : (
        <>
          <div className="flex items-start justify-end gap-2 pb-1">
            {phone ? null : (
              <div className="flex min-w-0 flex-1 flex-col gap-1">
                {heading(CHANGED_LABEL)}
                <p className="text-xs text-muted-foreground">
                  Everything here differs from what dux ships with. The reset on a
                  row puts that one back, and a row you reset stays until you leave.
                </p>
              </div>
            )}
            {resetAllButton}
          </div>
          {renderRows(changedList, true)}
        </>
      )
    ) : (
      <>
        {phone ? null : <div className="pb-1">{heading(topicLabel(view))}</div>}
        {renderRows(topicSettings(view), false)}
      </>
    )

  const searchBox = (
    <SearchField
      inputRef={searchRef}
      value={query}
      onChange={setQuery}
      label="Search settings"
    />
  )

  const nav = (
    <TopicNav
      view={searching ? null : phone ? null : view}
      changedCount={changedSettings.length}
      topicHasChanges={(topic) => topicSettings(topic).some(differs)}
      dim={searching && !phone}
      phone={phone}
      navEls={navEls}
      onPick={pickView}
    />
  )

  const providersHint =
    unsavedCount > 0
      ? "Save or cancel your unsaved changes first: closing Preferences would drop them."
      : null
  const configHint =
    unsavedCount > 0
      ? "Save or cancel your unsaved changes first: config.toml does not have them yet."
      : null
  // The topic rows' own height, and the padding that starts the words where the
  // rows' words start: the row's 8px padding and 8px gap, less the button's 6px gap.
  const railRow = { height: phone ? 48 : coarsePointer ? 40 : 32, indentRem: 0.625 }
  const openOtherDialogs = (
    <div className="flex flex-col gap-1">
      <ExplainedWhenDisabled
        disabled={unsavedCount > 0}
        hint={providersHint}
        className="flex w-full rounded-lg"
      >
        <ActionButton purpose="standard" icon={Bot} listRow={railRow} disabled={unsavedCount > 0} onClick={openProviders}>
          Edit agent providers…
        </ActionButton>
      </ExplainedWhenDisabled>
      <ExplainedWhenDisabled
        disabled={unsavedCount > 0}
        hint={configHint}
        className="flex w-full rounded-lg"
      >
        <ActionButton purpose="standard" icon={FileCode} listRow={railRow} disabled={unsavedCount > 0} onClick={openConfig}>
          Open config.toml…
        </ActionButton>
      </ExplainedWhenDisabled>
    </div>
  )

  const labelsOf = (keys: string[]) =>
    descriptors.filter((d) => keys.includes(d.key)).map((d) => d.label)
  const partialNotice =
    partialSave === null ? null : (
      <DialogCallout kind="caution" announce="alert">
        <p>
        {[
          "Part of the save went through.",
          partialSave.saved.length > 0 ? `Saved: ${joinWords(labelsOf(partialSave.saved))}.` : null,
          partialSave.writing.length > 0
            ? `Still being written: ${joinWords(labelsOf(partialSave.writing))}.`
            : null,
          `Not saved: ${joinWords(labelsOf(partialSave.failed))}, still marked unsaved; Save tries ${partialSave.failed.length === 1 ? "it" : "them"} again.`,
        ]
          .filter((part) => part !== null)
          .join(" ")}
        </p>
      </DialogCallout>
    )

  const inTopic = phone && step === "topic"

  // Focuses a topic instead of the search input on coarse pointers so opening
  // the modal does not raise the soft keyboard over the dialog.
  const initialFocus = (): HTMLElement | null => {
    if (inTopic) return backRef.current
    if (!phone && coarsePointer) return navEls.current.get(start.topic ?? "look") ?? null
    return (phone && leftTopic.current ? navEls.current.get(view) : null) ?? searchRef.current
  }
  const toTopics = () => {
    leftTopic.current = true
    setStep("topics")
  }

  const common = {
    kind: "form",
    open,
    onClosed,
    // Back with edits has set them aside, which closed the dialog already.
    onClose: (reason: ModalCloseReason) => {
      if (reason !== "back" || unsavedCount === 0) closeCustomizeWebapp()
    },
    beforeClose: (reason: ModalCloseReason) => {
      if (reason === "escape" && query !== "") {
        setQuery("")
        return "stay"
      }
      if (reason === "back" && inTopic) {
        toTopics()
        return "stay"
      }
      return "close"
    },
    // Back cannot stop to ask, so it sets the edits aside for the next opening.
    unsavedEdits: {
      changes: unsavedCount,
      holder: "Preferences has",
      leaves: [chip("config.toml")],
      setAside: () =>
        setAsidePreferencesDraft(
          {
            values: Object.fromEntries(unsavedSettings.map((d) => [d.key, overrides[d.key]])),
            saved: Object.fromEntries(
              unsavedSettings.map((d) => [d.key, editedOver[d.key] ?? originalOf(d)]),
            ),
          },
          unsavedCount,
          passwordTyped,
        ),
    },
    // Prevents closing mid-persist, which could close a freshly reopened dialog
    // on completion or make a landed write look discarded.
    busy: saving,
    leaveWhileBusy: () => {
      left.current = true
      closeCustomizeWebapp()
    },
    size: "w940",
    height: "h680",
    initialFocus,
    submit: {
      label:
        phone && unsavedCount > 0
          ? `Save ${unsavedCount} ${unsavedCount === 1 ? "change" : "changes"}`
          : "Save",
      tone: "primary",
      onSelect: () => void save(),
      busy: saving,
    },
  } as const

  const confirm = (
    <ConfirmResetAll
      names={resetAll?.names ?? null}
      onCancel={() => setResetAll(null)}
      onConfirm={confirmResetAll}
      finalFocus={() => {
        if (!resetAllDone.current) return true
        resetAllDone.current = false
        return (phone ? backRef.current : navEls.current.get("changed")) ?? true
      }}
    />
  )

  if (phone) {
    return (
      <>
        <Modal
          {...common}
          title={
            !inTopic ? "Preferences" : view === "changed" ? CHANGED_LABEL : topicLabel(view)
          }
          step={inTopic ? "topic" : "topics"}
          back={inTopic ? { label: "all topics", onSelect: toTopics } : undefined}
          backRef={backRef}
          toolbar={inTopic ? undefined : searchBox}
          footerNote={partialNotice ?? undefined}
        >
          {inTopic ? (
            viewBody
          ) : searching ? (
            searchResults
          ) : (
            <div className="flex flex-col">
              {nav}
              <div aria-hidden className="my-1.5 h-px shrink-0 bg-border" />
              {openOtherDialogs}
            </div>
          )}
        </Modal>
        {confirm}
      </>
    )
  }

  return (
    <>
      <Modal
        {...common}
        title="Preferences"
        description={
          <>
            Saved to <InlineCode>config.toml</InlineCode> and applied to every connected
            browser.
          </>
        }
        footerNote={
          <span aria-live="polite">
            {unsavedCount > 0 ? unsavedChangesLabel(unsavedCount) : null}
          </span>
        }
      >
        <div className="grid min-h-0 flex-1 grid-cols-[13.75rem_minmax(0,1fr)] grid-rows-[minmax(0,1fr)] gap-6">
          <div className="flex min-h-0 flex-col gap-3">
            {searchBox}
            {/* 3px bleed keeps topic focus rings unclipped inside the overflow box. */}
            <div className="-m-[3px] min-h-0 shrink overflow-y-auto p-[3px]">{nav}</div>
            <div className="flex-1" />
            {openOtherDialogs}
          </div>
          {/* 3px bleed keeps focus rings unclipped while `-ml-[3px]`/`pr-[9px]`
              preserve alignment; keyed by view to reset scroll position on switch. */}
          <ScrollArea
            key={searching ? "search" : view}
            className="-ml-[3px] h-full min-h-0 pr-[9px]"
          >
            <div className="flex min-h-full flex-col px-[3px] pb-[3px]">
              {searching ? searchResults : viewBody}
            </div>
          </ScrollArea>
        </div>
        {partialNotice}
      </Modal>
      {confirm}
    </>
  )
}

// Rendered as a sibling of the form modal; nested dialogs draw no overlay.
function ConfirmResetAll({
  names,
  onCancel,
  onConfirm,
  finalFocus,
}: {
  names: string[] | null
  onCancel: () => void
  onConfirm: () => void
  finalFocus: () => HTMLElement | boolean
}) {
  // Kept through the close, so the closing confirm still says what it said.
  const [shown, setShown] = useState<string[]>(names ?? [])
  if (names !== null && names !== shown) setShown(names)
  const count = shown.length
  return (
    <Modal
      kind="confirm"
      open={names !== null}
      onClose={onCancel}
      title={
        count === 1
          ? "Reset 1 setting to its default?"
          : `Reset ${count} settings to their defaults?`
      }
      description={
        <>
          {joinWords(shown)} {count === 1 ? "goes" : "go"} back to what dux ships
          with. <InlineCode>config.toml</InlineCode> is written when you save.
        </>
      }
      cancelLabel="Cancel"
      confirm={{
        label: count === 1 ? "Reset 1 setting" : `Reset ${count} settings`,
        tone: "destructive",
        onSelect: onConfirm,
      }}
      finalFocus={finalFocus}
    />
  )
}

export function CustomizeWebappDialog() {
  const { customizeWebappOpen } = useDux()
  const life = useModalLifetime(customizeWebappOpen)
  // Keyed by the open, so each one starts from the draft that opening hands it.
  return life.mounted ? (
    <PreferencesForm key={life.epoch} open={customizeWebappOpen} onClosed={life.onClosed} />
  ) : null
}
