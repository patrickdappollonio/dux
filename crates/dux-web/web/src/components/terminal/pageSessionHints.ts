// Page-lifetime hint latches at module scope so each modifier hint fires at
// most once per page load even as panes remount across switches and resizes.
import { notifyInfo } from "@/lib/notify"

let mouseCaptureHintFired = false
let linkForwardHintFired = false

export function mouseCaptureHintShown(): boolean {
  return mouseCaptureHintFired
}

export function raiseMouseCaptureHint(isMac: boolean): void {
  if (mouseCaptureHintFired) return
  mouseCaptureHintFired = true
  notifyInfo(
    `This app is using the mouse. Hold ${
      isMac ? "⌥ Option" : "Shift"
    } and drag to select and copy to your device.`,
  )
}

export function raiseLinkForwardHint(isMac: boolean): void {
  if (linkForwardHintFired) return
  linkForwardHintFired = true
  notifyInfo(
    `dux opened that link in your browser. Hold ${
      isMac ? "⌘ Command" : "Ctrl"
    } and click to send the click to the app instead.`,
  )
}
