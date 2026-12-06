import { Info } from "lucide-react"

import { lazy, type ReactNode, Suspense, useRef, useState } from "react"

import { Spinner } from "@/components/Spinner"
import { ChunkBoundary } from "@/components/ChunkBoundary"
import { ErrorLine } from "@/components/ErrorLine"
import { Notice } from "@/components/Notice"
import { StaleSaveNotice } from "@/components/StaleSaveNotice"
import { Modal, useHeldWhileClosed, useModalLifetime } from "@/components/modal"
import { ListLine } from "@/components/ui/empty"
import { InlineCode } from "@/components/ui/inline-code"
import { PASSWORD_EDIT_REFUSAL } from "@/lib/configApi"
import { renderInlineCode } from "@/lib/inlineMarkdown"
import type { Notice as NoticeWords } from "@/lib/notify"
import { chip, renderProse } from "@/lib/prose"
import {
  closeConfigEditor,
  dismissConfigEditorConflict,
  openConfigEditor,
  saveConfigEditor,
  useDux,
} from "@/lib/store"

// Lazy-loaded so mounting this dialog closed does not pull Monaco into the initial bundle.
const CodeEditor = lazy(() => import("@/components/CodeEditor"))

// dux's names as chips. Of a plain sentence only the fixed password refusal is
// formatted; a parse error echoes the person's TOML verbatim.
function errorWords(error: NoticeWords | null): ReactNode {
  if (error === null) return null
  if (typeof error !== "string") return renderProse(error)
  return error === PASSWORD_EDIT_REFUSAL ? renderInlineCode(error) : error
}

function ConfigEditorForm({
  text,
  setText,
  error,
  conflict,
  saving,
}: {
  text: string
  setText: (text: string) => void
  error: NoticeWords | null
  conflict: string | null
  saving: boolean
}) {
  return (
    <>
      <div className="h-[60dvh] shrink-0 overflow-hidden rounded-md border border-border max-md:h-auto max-md:min-h-48 max-md:flex-1">
        {/* Outside Suspense so a failed chunk load shows the reload UI instead of hanging. */}
        <ChunkBoundary area="dialog">
          <Suspense
            fallback={
              <div className="flex h-full items-center justify-center text-muted-foreground">
                <Spinner kind="ring" size="lg" />
              </div>
            }
          >
            <CodeEditor
              path="config.toml"
              value={text}
              onChange={setText}
              onSave={() => {
                if (!saving) saveConfigEditor(text)
              }}
              readOnly={saving}
              readOnlyReason="dux is saving this file. Edit it again once dux has answered."
            />
          </Suspense>
        </ChunkBoundary>
      </div>
      {conflict ? (
        <StaleSaveNotice
          // Server refusal string uses backticks to mark command chips.
          message={renderInlineCode(conflict)}
          reloadLabel="Reload the file"
          onKeepEditing={dismissConfigEditorConflict}
          onReload={() => openConfigEditor()}
        />
      ) : null}
      <ErrorLine shape="log">{errorWords(error)}</ErrorLine>
      <Notice shape="box" tone="info" announce="static" icon={Info}>
        <span>
          Saving writes <InlineCode>config.toml</InlineCode> to disk but
          does not apply it. Run <span className="font-medium">Reload config</span>{" "}
          from the app menu&rsquo;s <span className="font-medium">Configuration</span>{" "}
          submenu to apply your changes.
        </span>
      </Notice>
    </>
  )
}

export function ConfigEditorDialog() {
  const { configEditorOpen } = useDux()
  const life = useModalLifetime(configEditorOpen)
  return life.mounted ? (
    <ConfigEditor key={life.epoch} open={configEditorOpen} onClosed={life.onClosed} />
  ) : null
}

function ConfigEditor({ open, onClosed }: { open: boolean; onClosed: () => void }) {
  const state = useDux()
  // Hold store fields during close animation so a failed load does not flash an editable editor.
  const content = useHeldWhileClosed(open, state.configEditorContent)
  const loading = useHeldWhileClosed(open, state.configEditorLoading)
  const error = useHeldWhileClosed(open, state.configEditorError)
  const conflict = useHeldWhileClosed(open, state.configEditorConflict ?? null)
  const saving = useHeldWhileClosed(open, state.configEditorSaving)
  // Draft lives above the loading branch so one Modal stays mounted and keeps focus.
  const [text, setText] = useState(content)
  const [seenLoading, setSeenLoading] = useState(loading)
  if (seenLoading !== loading) {
    setSeenLoading(loading)
    if (!loading) setText(content)
  }
  const loadFailed = !loading && error !== null && !content
  // Initial focus target while loading so focus does not fall back to Cancel.
  const bodyRef = useRef<HTMLDivElement | null>(null)

  return (
    <Modal
      kind="form"
      open={open}
      onClose={closeConfigEditor}
      onClosed={onClosed}
      size="4xl"
      initialFocus={bodyRef}
      unsavedEdits={{
        changes: !loading && !loadFailed && text !== content ? 1 : 0,
        holder: "The config file has",
        leaves: [chip("config.toml")],
      }}
      title={
        <>
          Edit <InlineCode>config.toml</InlineCode>
        </>
      }
      description="Edit the dux configuration. It is validated before saving; invalid TOML is rejected with the reason. Saving does not apply the change; run “Reload config” afterwards."
      submit={
        loadFailed
          ? { label: "Retry", tone: "primary", onSelect: () => openConfigEditor() }
          : {
              label: "Save",
              tone: "primary",
              onSelect: () => {
                if (!saving) saveConfigEditor(text)
              },
              busy: saving,
              disabledReason: loading ? "The file is still loading." : null,
            }
      }
    >
      <div ref={bodyRef} tabIndex={-1} className="flex flex-1 flex-col gap-4 outline-none">
        {loading ? (
          <ListLine muted>Loading config.toml…</ListLine>
        ) : loadFailed ? (
          // Rendering an empty editor on load failure would let Save overwrite config.toml.
          <ListLine>
            <ErrorLine>{errorWords(error)}</ErrorLine>
          </ListLine>
        ) : (
          <ConfigEditorForm
            text={text}
            setText={setText}
            error={error}
            conflict={conflict}
            saving={saving}
          />
        )}
      </div>
    </Modal>
  )
}
