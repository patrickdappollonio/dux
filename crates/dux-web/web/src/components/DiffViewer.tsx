import { useEffect, useMemo, useRef, useState } from "react"
import { DiffEditor, type DiffOnMount } from "@monaco-editor/react"
import type { editor as MonacoEditor, IDisposable } from "monaco-editor"
// Importing the shared bootstrap wires Monaco's self-host (workers + bundled
// instance) before DiffEditor mounts.
import { DIFF_EDITOR_THEME_PROPS, monacoLanguageForPath } from "@/lib/monacoSetup"
import { allDeleteDiffOptions } from "@/lib/diffPresentation"
import { diffQuitEarly } from "@/lib/diffComputation"

interface DiffViewerProps {
  // Worktree-relative path, used only to pick the syntax language for both sides.
  path: string
  // Per-file language override; wins over the path-derived guess for both sides.
  language?: string
  // File content at HEAD ("" for an added file → all-insert diff).
  original: string
  // Working-copy content ("" for a deleted file → all-delete diff).
  modified: string
  // True for an all-delete diff, paired with the caller's CSS marker class to
  // suppress Monaco's phantom inserted-line chrome.
  allDelete?: boolean
}

// Read-only inline diff of HEAD against the working copy; default-exported so
// Monaco's DiffEditor lazy-loads as its own chunk.
export default function DiffViewer({
  path,
  language: languageOverride,
  original,
  modified,
  allDelete = false,
}: DiffViewerProps) {
  const inferred = useMemo(() => monacoLanguageForPath(path), [path])
  const language = languageOverride ?? inferred

  // Captured on mount so this component owns disposal: @monaco-editor/react
  // disposes models before the widget, which Monaco 0.55 asserts on.
  const modelsRef = useRef<MonacoEditor.IDiffEditorModel | null>(null)
  const editorRef = useRef<MonacoEditor.IStandaloneDiffEditor | null>(null)
  const diffListenerRef = useRef<IDisposable | null>(null)
  const [quitEarly, setQuitEarly] = useState(false)
  const handleMount: DiffOnMount = (editorInstance) => {
    editorRef.current = editorInstance
    modelsRef.current = editorInstance.getModel()
    diffListenerRef.current = editorInstance.onDidUpdateDiff(() => {
      setQuitEarly(diffQuitEarly(editorInstance))
    })
  }
  useEffect(() => {
    return () => {
      const editor = editorRef.current
      const models = modelsRef.current
      editorRef.current = null
      modelsRef.current = null
      diffListenerRef.current?.dispose()
      diffListenerRef.current = null
      if (!models) return
      // React runs parent cleanups before children, so detach models from the
      // still-live DiffEditor widget before disposing them.
      try {
        editor?.setModel(null)
      } catch {
        // Widget already disposed; fall through to model disposal.
      }
      if (!models.original.isDisposed()) models.original.dispose()
      if (!models.modified.isDisposed()) models.modified.dispose()
    }
  }, [])

  return (
    <div className="flex h-full min-h-0 flex-col">
      {quitEarly && (
        <p
          className="border-b border-border bg-muted/40 px-3 py-2 text-xs text-muted-foreground"
          data-testid="diff-quit-early-notice"
        >
          This diff was cut short because it took too long to compute; the
          highlights may be coarse.
        </p>
      )}
      <div className="min-h-0 flex-1">
        <DiffEditor
          {...DIFF_EDITOR_THEME_PROPS}
          original={original}
          modified={modified}
          language={language}
          onMount={handleMount}
          // Stop @monaco-editor/react from disposing models before the widget;
          // unmount cleanup detaches and disposes them in order.
          keepCurrentOriginalModel
          keepCurrentModifiedModel
          options={{
            readOnly: true,
            // Explicit because Monaco controls the original side separately from readOnly.
            originalEditable: false,
            renderSideBySide: false,
            fontSize: 14,
            lineHeight: 1.6,
            // Insets code past the line-number gutter (Monaco defaults to ~10px).
            lineDecorationsWidth: 16,
            wordWrap: "on",
            minimap: { enabled: false },
            scrollBeyondLastLine: false,
            automaticLayout: true,
            renderMarginRevertIcon: false,
            // 30s (Monaco's 5s default truncates large readable files).
            maxComputationTime: 30000,
            ...allDeleteDiffOptions(allDelete),
          }}
        />
      </div>
    </div>
  )
}
