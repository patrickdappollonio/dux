// `getDiffComputationResult` exists on Monaco's diff widget at runtime but is
// omitted from monaco-editor 0.57.0's `editor.api.d.ts`; drop once typed upstream.
interface DiffComputationReader {
  getDiffComputationResult?: () => { quitEarly?: boolean } | null
}

export function diffQuitEarly(editor: unknown): boolean {
  const reader = editor as DiffComputationReader | null
  if (typeof reader?.getDiffComputationResult !== "function") return false
  return reader.getDiffComputationResult()?.quitEarly === true
}
