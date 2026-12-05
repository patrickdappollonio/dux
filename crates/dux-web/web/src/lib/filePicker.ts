// Browser file-picker promise wrapper; React ownership lives in `hooks/use-file-picker.tsx`.

// In-flight abandon callback per input element (multiple panes can own pickers;
// WeakMap drops entries when unmounted).
const pending = new WeakMap<HTMLInputElement, () => void>()

/** Open the OS file picker on `input` (resolving `[]` on cancel). Calls `click()`
 * synchronously inside the caller's user activation (pinned by `filePicker.test.ts`). */
export function pickFiles(input: HTMLInputElement): Promise<File[]> {
  // Settle any prior open (older browsers omit `cancel`) and detach its listeners.
  pending.get(input)?.()
  return new Promise<File[]>((resolve) => {
    const finish = (files: File[]) => {
      input.removeEventListener("change", onChange)
      input.removeEventListener("cancel", onCancel)
      if (pending.get(input) === abandon) pending.delete(input)
      resolve(files)
    }
    const onChange = () => finish(Array.from(input.files ?? []))
    const onCancel = () => finish([])
    const abandon = () => finish([])
    input.addEventListener("change", onChange)
    input.addEventListener("cancel", onCancel)
    pending.set(input, abandon)
    // Re-picking the same file otherwise fires no `change` at all.
    input.value = ""
    input.click()
  })
}
