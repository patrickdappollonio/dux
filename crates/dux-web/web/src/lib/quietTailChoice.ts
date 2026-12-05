// Page-load open/closed override for the sidebar's Inactive tail (`null` = auto).
// Kept at module scope so `QuietTail` unmounting on navigation preserves it.
let choice: boolean | null = null

export function quietTailManualChoice(): boolean | null {
  return choice
}

export function setQuietTailManualChoice(next: boolean): void {
  choice = next
}

export function resetQuietTailManualChoiceForTests(): void {
  choice = null
}
