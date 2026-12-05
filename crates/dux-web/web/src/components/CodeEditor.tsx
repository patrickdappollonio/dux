import { useEffect, useLayoutEffect, useRef } from "react"
import { Editor } from "@monaco-editor/react"
import type { editor } from "monaco-editor"
// Importing monacoSetup runs the self-host Monaco worker bootstrap once.
import { monaco } from "@/lib/monacoSetup"
import { autoRevertLanguageId } from "@/lib/editorLanguage"

// Re-exported so callers can type a monaco ref without importing monacoSetup,
// whose eager bootstrap would defeat lazy-loading CodeEditor.
export type MonacoInstance = typeof monaco

interface CodeEditorProps {
  // The worktree-relative path: Monaco infers the language from its extension.
  path: string
  // Per-file language override; undefined falls back to Monaco's URI inference.
  language?: string
  value: string
  onChange: (value: string, path: string) => void
  onSave: () => void
  // Fired once on mount so the parent can dispose closed tabs' models by URI;
  // CodeEditor does not dispose models itself.
  onReady?: (mon: MonacoInstance) => void
  // Called with the editor on mount and null on unmount.
  onEditorChange?: (ed: editor.IStandaloneCodeEditor | null) => void
  // Read and emit model text with LF line breaks regardless of the browser's
  // default EOL style.
  lfText?: boolean
  // Disables edits in Monaco; readOnlyReason is shown when a keystroke is blocked.
  readOnly?: boolean
  readOnlyReason?: string
}

function modelText(
  model: editor.ITextModel,
  mon: typeof monaco,
  lfText: boolean,
): string {
  return lfText ? model.getValue(mon.editor.EndOfLinePreference.LF) : model.getValue()
}

export default function CodeEditor({
  path,
  language,
  value,
  onChange,
  onSave,
  onReady,
  onEditorChange,
  lfText = false,
  readOnly = false,
  readOnlyReason,
}: CodeEditorProps) {
  const editorRef = useRef<editor.IStandaloneCodeEditor | null>(null)
  const monacoRef = useRef<typeof monaco | null>(null)
  const lastLanguageRef = useRef<{ language?: string; path: string }>({
    language,
    path,
  })
  // @monaco-editor/react ignores `language={undefined}`, leaving the old
  // language on the model; revert it explicitly when cleared to Auto.
  useEffect(() => {
    const prev = lastLanguageRef.current
    const next = { language, path }
    lastLanguageRef.current = next
    const mon = monacoRef.current
    const model = editorRef.current?.getModel()
    if (!mon || !model) return
    const revertTo = autoRevertLanguageId(
      prev,
      next,
      mon.languages.getLanguages(),
    )
    if (revertTo !== null) mon.editor.setModelLanguage(model, revertTo)
  }, [language, path])

  // Set during programmatic model edits so onChange ignores them.
  const programmaticRef = useRef(false)

  // Ref so onMount (bound on first render by @monaco-editor/react) reads the latest buffer.
  const bufferRef = useRef({ path, value, lfText })
  useLayoutEffect(() => {
    bufferRef.current = { path, value, lfText }
  })
  // Sync a retained Monaco model when @monaco-editor/react skips pushing an
  // unchanged value prop across tab switches or remounts.
  function bringModelToBuffer(
    ed: editor.IStandaloneCodeEditor | null,
    mon: typeof monaco | null,
  ): void {
    const { path, value, lfText } = bufferRef.current
    const model = ed?.getModel()
    if (!model || !mon) return
    if (model.uri.toString() !== mon.Uri.parse(path).toString()) return
    if (modelText(model, mon, lfText) === value) return
    programmaticRef.current = true
    try {
      model.pushStackElement()
      model.pushEditOperations(
        [],
        [{ range: model.getFullModelRange(), text: value, forceMoveMarkers: true }],
        () => null,
      )
      model.pushStackElement()
    } finally {
      programmaticRef.current = false
    }
  }

  // Runs after child <Editor> effects swap models or push value.
  useEffect(() => {
    bringModelToBuffer(editorRef.current, monacoRef.current)
  }, [path, value])

  // Ref so the Ctrl/Cmd+S command bound once at mount calls the latest onSave.
  const saveRef = useRef(onSave)
  useEffect(() => {
    saveRef.current = onSave
  })

  // Ref so mount and unmount cleanup reach the latest onEditorChange.
  const editorChangeRef = useRef(onEditorChange)
  useEffect(() => {
    editorChangeRef.current = onEditorChange
  })
  useEffect(() => {
    return () => editorChangeRef.current?.(null)
  }, [])

  function handleMount(
    ed: editor.IStandaloneCodeEditor,
    mon: typeof monaco,
  ): void {
    editorRef.current = ed
    monacoRef.current = mon
    ed.addCommand(mon.KeyMod.CtrlCmd | mon.KeyCode.KeyS, () => saveRef.current())
    onReady?.(mon)
    editorChangeRef.current?.(ed)
    bringModelToBuffer(ed, mon)
  }

  return (
    <Editor
      theme="vs-dark"
      path={path}
      language={language}
      value={value}
      onChange={(v, ev) => {
        // Ignore Monaco flush events (setValue on read-only models, which can
        // also strip a leading U+FEFF); only user edits belong in the draft.
        if (ev?.isFlush) return
        if (programmaticRef.current) return
        // Drop events whose active model does not match this render's path: on
        // a tab switch @monaco-editor/react can fire the old handler for the new model.
        const model = editorRef.current?.getModel()
        const mon = monacoRef.current
        if (model && mon && model.uri.toString() !== mon.Uri.parse(path).toString()) {
          return
        }
        onChange(lfText && model && mon ? modelText(model, mon, true) : (v ?? ""), path)
      }}
      onMount={handleMount}
      options={{
        // Matches the app's text-sm body size.
        fontSize: 14,
        // Monaco treats values below 8 as a font-size multiplier (8+ are px).
        lineHeight: 1.6,
        wordWrap: "on",
        minimap: { enabled: false },
        scrollBeyondLastLine: false,
        automaticLayout: true,
        tabSize: 2,
        renderWhitespace: "selection",
        readOnly,
        ...(readOnly && readOnlyReason
          ? { readOnlyMessage: { value: readOnlyReason } }
          : {}),
      }}
    />
  )
}
