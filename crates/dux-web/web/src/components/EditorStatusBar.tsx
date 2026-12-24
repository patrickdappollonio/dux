import { useEffect, useLayoutEffect, useRef, useState } from "react"
import { Code2, FileType, Laptop } from "lucide-react"

import { LanguagePickerList } from "@/components/LanguagePickerList"
import { UnsavedDot } from "@/components/UnsavedDot"
import { SimpleTooltip } from "@/components/SimpleTooltip"
import { StartTruncatedText } from "@/components/StartTruncatedText"
import { ActionButton } from "@/components/ui/action-button"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import {
  Popover,
  PopoverContent,
  PopoverTrigger,
} from "@/components/ui/popover"
import type { LanguageChoice } from "@/lib/editorLanguage"
import {
  cursorLabel,
  formatFileSize,
  indentationLabel,
  lineCountLabel,
  readEditorStatus,
  type EditorCursorStatus,
  type EditorStatusSource,
  type StatusBarPlan,
} from "@/lib/editorStatus"
import { formatMediaTime } from "@/lib/mediaPlayer"
import { cn } from "@/lib/utils"
import { copyToClipboard } from "@/lib/clipboard"
import { notifyError, notifySuccess } from "@/lib/notify"
import { chip, prose } from "@/lib/prose"

interface Subscription {
  dispose(): void
}

// The editor events the bar follows, on top of what it reads. Structural, like
// `EditorStatusSource`, so Monaco's real editor fits it and a test can fake it.
export interface StatusBarEditor extends EditorStatusSource {
  onDidChangeCursorSelection(listener: () => void): Subscription
  onDidChangeModelContent(listener: () => void): Subscription
  onDidChangeModel(listener: () => void): Subscription
  onDidChangeModelOptions(listener: () => void): Subscription
}

// The live half, kept in this component rather than in the editor body, so a
// keystroke or a cursor move re-renders one thin bar and not the whole editor.
function useEditorCursorStatus(
  editor: StatusBarEditor | null,
): EditorCursorStatus | null {
  // Tagged with its source editor so a previous editor's reading is not painted
  // during the render before the new editor's effect runs.
  const [reading, setReading] = useState<{
    editor: StatusBarEditor
    status: EditorCursorStatus | null
  } | null>(null)
  useEffect(() => {
    if (editor === null) return
    const refresh = () => setReading({ editor, status: readEditorStatus(editor) })
    refresh()
    const subscriptions = [
      editor.onDidChangeCursorSelection(refresh),
      editor.onDidChangeModelContent(refresh),
      // A path switch swaps the model under the same editor.
      editor.onDidChangeModel(refresh),
      // Indentation detection lands as an options change.
      editor.onDidChangeModelOptions(refresh),
    ]
    return () => {
      for (const s of subscriptions) s.dispose()
    }
  }, [editor])
  return editor !== null && reading?.editor === editor ? reading.status : null
}

// Under 40px tall with a fine pointer because its neighbours (dirty dot and
// read-only label) are inert text; coarse pointers get the 40px floor. In the
// dialog it is a quiet button at the dialog buttons' height, like the controls
// beside it.
function PathCopyButton({ path, inDialog }: { path: string; inDialog: boolean }) {
  function copy(): void {
    void copyToClipboard(path).then((ok) => {
      if (ok) notifySuccess(prose`Copied ${chip(path)} to the clipboard.`)
      else
        notifyError(
          prose`Couldn't copy ${chip(path)}: the browser refused the clipboard.`,
        )
    })
  }
  if (inDialog) {
    return (
      <SimpleTooltip content="Copy path">
        <ActionButton
          purpose="quiet"
          quietIn="controlStrip"
          size="md"
          width="shrinkStart"
          wordsAre="path"
          onClick={copy}
          aria-label={`Copy path ${path}`}
        >
          {path}
        </ActionButton>
      </SimpleTooltip>
    )
  }
  return (
    <SimpleTooltip content="Copy path">
      <button
        type="button"
        onClick={copy}
        aria-label={`Copy path ${path}`}
        className="flex h-full min-w-0 items-center rounded-sm text-left outline-none hover:underline focus-visible:ring-2 focus-visible:ring-ring pointer-coarse:h-10 pointer-coarse:min-w-10"
      >
        <StartTruncatedText
          text={path}
          className="min-w-0 font-mono text-foreground"
        />
      </button>
    </SimpleTooltip>
  )
}

const DESKTOP_ONLY = "max-md:hidden"

// The bar's own menu buttons are quiet, as a code editor's status bar is: words
// at rest, a button on hover and focus; in the dialog at the dialog buttons' size.
function barButtonLook(inDialog: boolean) {
  return { purpose: "quiet", quietIn: "controlStrip", size: inDialog ? "md" : "xs" } as const
}

export function EditorStatusBar({
  plan,
  editor,
  inDialog = false,
  languageLabel,
  languagePicker,
  encodingItems = null,
  localEditor = null,
}: {
  plan: StatusBarPlan
  editor: StatusBarEditor | null
  // The editor opened as a dialog: the bar's controls take the dialog buttons' height.
  inDialog?: boolean
  languageLabel: string
  languagePicker: {
    choices: readonly LanguageChoice[]
    current: string | undefined
    onPick: (id: string | null) => void
    // Focus target if the language picker unmounts while open.
    fallbackFocus?: () => HTMLElement | null
  }
  encodingItems?: React.ReactNode
  localEditor?: { items: React.ReactNode; opening: boolean } | null
}) {
  const status = useEditorCursorStatus(plan.editing ? editor : null)
  const [languageOpen, setLanguageOpen] = useState(false)
  // Reset while hidden so switching back to a text file does not reopen it.
  if (!plan.language && languageOpen) setLanguageOpen(false)
  const languageWasOpen = useRef(false)
  function changeLanguageOpen(open: boolean): void {
    languageWasOpen.current = open
    setLanguageOpen(open)
  }
  const { fallbackFocus } = languagePicker
  useLayoutEffect(() => {
    if (plan.language || !languageWasOpen.current) return
    languageWasOpen.current = false
    const at = document.activeElement
    if (at === null || at === document.body) fallbackFocus?.()?.focus()
  }, [plan.language, fallbackFocus])
  return (
    // Fixed height prevents layout shift as bar items appear and disappear. At
    // phone width and under a finger its controls are a finger tall, so the bar
    // is that and its 1px top border; in the dialog they are a dialog button
    // tall, 32px on a computer.
    <div
      className={cn(
        "flex shrink-0 items-center gap-3 border-t px-3 text-xs text-muted-foreground max-md:h-10.25 pointer-coarse:h-10.25",
        inDialog ? "h-8.25" : "h-6.5",
      )}
    >
      {plan.path !== null && (
        <div className="flex min-w-0 flex-1 items-center gap-2">
          <PathCopyButton path={plan.path} inDialog={inDialog} />
          {plan.dirty && (
            <UnsavedDot />
          )}
          {plan.readOnly && (
            <SimpleTooltip
              content={
                plan.readOnlyReason ??
                "This file is read-only: it is a symlink to an external file or a .git path"
              }
            >
              <span className="shrink-0">read-only</span>
            </SimpleTooltip>
          )}
        </div>
      )}
      <div className="ml-auto flex shrink-0 items-center gap-3">
        {status !== null && (
          <>
            <span className={cn("tabular-nums", DESKTOP_ONLY)}>
              {cursorLabel(status)}
            </span>
            <span className={cn("tabular-nums", DESKTOP_ONLY)}>
              {lineCountLabel(status.lineCount)}
            </span>
            <span className={DESKTOP_ONLY}>
              {indentationLabel(status.indentation)}
            </span>
            {/* The style a save writes: the file's, not the editor model's,
                which always holds LF and is converted at the save. */}
            {plan.mixedEol ? (
              <SimpleTooltip
                content={`Mixed line endings: a save writes every one as ${plan.eol ?? status.eol}`}
              >
                <span className={DESKTOP_ONLY}>Mixed</span>
              </SimpleTooltip>
            ) : (
              <span className={DESKTOP_ONLY}>{plan.eol ?? status.eol}</span>
            )}
          </>
        )}
        {plan.duration !== null && (
          <SimpleTooltip content="Length">
            <span className="tabular-nums">
              {formatMediaTime(plan.duration, plan.duration)}
            </span>
          </SimpleTooltip>
        )}
        {plan.dimensions !== null && (
          <span className="tabular-nums">
            {plan.dimensions.width} × {plan.dimensions.height}
          </span>
        )}
        {plan.size !== null && (
          <SimpleTooltip content="Size on disk when last read or saved">
            <span className={cn("tabular-nums", DESKTOP_ONLY)}>
              {formatFileSize(plan.size)}
            </span>
          </SimpleTooltip>
        )}
        {plan.encoding !== null && (
          // On every screen, unlike the language picker: on a phone this is
          // the bar's one control and the encoding menu's only home.
          <span className="inline-flex">
            <DropdownMenu>
              <SimpleTooltip content={`File encoding: ${plan.encoding}`}>
                <DropdownMenuTrigger
                  render={
                    <ActionButton
                      {...barButtonLook(inDialog)}
                      icon={FileType}
                      opensMenu
                      aria-label={`File encoding: ${plan.encoding}`}
                    >
                      {plan.encoding}
                    </ActionButton>
                  }
                />
              </SimpleTooltip>
              <DropdownMenuContent align="end" side="top">
                {encodingItems}
              </DropdownMenuContent>
            </DropdownMenu>
          </span>
        )}
        {plan.language && (
          <span className={cn("inline-flex", DESKTOP_ONLY)}>
            {/* Popover instead of DropdownMenu: the search input fights a menu's
                typeahead and focus handling. */}
            <Popover open={languageOpen} onOpenChange={changeLanguageOpen}>
              <SimpleTooltip content={`Syntax language: ${languageLabel}`}>
                <PopoverTrigger
                  render={
                    <ActionButton
                      {...barButtonLook(inDialog)}
                      icon={Code2}
                      opensMenu
                      aria-label={`Syntax language: ${languageLabel}`}
                    >
                      {languageLabel}
                    </ActionButton>
                  }
                />
              </SimpleTooltip>
              <PopoverContent
                align="end"
                side="top"
                className="w-64 p-0"
                aria-label="Syntax language"
              >
                <LanguagePickerList
                  choices={languagePicker.choices}
                  current={languagePicker.current}
                  onPick={(id) => {
                    languagePicker.onPick(id)
                    changeLanguageOpen(false)
                  }}
                />
              </PopoverContent>
            </Popover>
          </span>
        )}
        {localEditor !== null && (
          // Desktop only: a phone reaches the same menu through the header's
          // fold.
          <span className={cn("inline-flex", DESKTOP_ONLY)}>
            <DropdownMenu>
              <SimpleTooltip content="Open this file in an editor on the machine dux runs on">
                <DropdownMenuTrigger
                  render={
                    <ActionButton
                      {...barButtonLook(inDialog)}
                      icon={Laptop}
                      opensMenu
                      loading={localEditor.opening}
                    >
                      Open local editor
                    </ActionButton>
                  }
                />
              </SimpleTooltip>
              <DropdownMenuContent align="end" side="top">
                {localEditor.items}
              </DropdownMenuContent>
            </DropdownMenu>
          </span>
        )}
      </div>
    </div>
  )
}
