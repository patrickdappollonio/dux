// The terminal pane's teaching hints; `raiseTeachingHint` decides whether each shows.
import { hintAskedThisPage, raiseTeachingHint } from "@/lib/teachingHints"
import { primaryModifierLabel } from "@/lib/termkeys"

export function mouseCaptureHintShown(): boolean {
  return hintAskedThisPage("mouse_capture")
}

export function raiseMouseCaptureHint(isMac: boolean): void {
  raiseTeachingHint(
    "mouse_capture",
    `This app is using the mouse. Hold ${
      isMac ? "⌥ Option" : "Shift"
    } and drag to select and copy to your device.`,
  )
}

export function raiseLinkForwardHint(isMac: boolean): void {
  raiseTeachingHint(
    "link_forward",
    `dux opened that link in your browser. Hold ${primaryModifierLabel(isMac)} and click to send the click to the app instead.`,
  )
}
