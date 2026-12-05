// Isolated reload wrapper so callers can mock it without jsdom navigation.
// Disarms the editor's beforeunload guard so app-initiated reloads stay silent.
import { disarmBeforeUnloadGuard } from "./editorDrafts"

export function reloadPage(): void {
  disarmBeforeUnloadGuard()
  window.location.reload()
}
