import type { ButtonPurpose } from "@/components/ui/action-button"

/** The look of an action that stands alone in a dialog, outside its footer
 * bar: a door, a step that leads on, a Back. It is outlined like Cancel, so it
 * reads as a button before a hover; only a link is drawn as a link. The one
 * place to give those actions another look. */
export const DIALOG_ACTION_PURPOSE = "standard" as const satisfies ButtonPurpose
