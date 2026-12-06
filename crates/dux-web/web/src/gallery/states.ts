/** The columns of the button sample page. */
export const STATES = ["rest", "hover", "focus", "pressed", "disabled", "loading", "open"] as const
export type State = (typeof STATES)[number]
