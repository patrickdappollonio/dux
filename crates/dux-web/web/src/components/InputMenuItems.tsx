import {
  Keyboard,
  KeyboardOff,
  MessageSquare,
  Minimize2,
  Paperclip,
  SquareTerminal,
} from "lucide-react"

import { DropdownMenuItem } from "@/components/ui/dropdown-menu"
import {
  exitTheater,
  mobileAccessoryBarVisible,
  setAccessoryBarVisibility,
  useDux,
} from "@/lib/store"
import { keysToggleLabel } from "@/lib/paneInputGroup"
import { switchTypingSurface } from "@/lib/typingSurface"

// Labelled for the target surface rather than the active one.
function surfaceSwitchRow(composeSurface: boolean) {
  return composeSurface
    ? {
        icon: <SquareTerminal />,
        label: "Type directly in the terminal",
        target: "direct" as const,
      }
    : {
        icon: <MessageSquare />,
        label: "Use virtual input",
        target: "compose" as const,
      }
}

/** Shared menu items for a pane's Input group. Callers control which items
 * render; this component performs no visibility gating of its own. */
export function InputMenuItems({
  attach = false,
  surfaceSwitch = false,
  keysToggle = false,
  theaterExit = false,
  onAttach,
  composeSurface = false,
}: {
  /** Shows "Attach a file…" when uploads are enabled and this client drives the row. */
  attach?: boolean
  surfaceSwitch?: boolean
  keysToggle?: boolean
  theaterExit?: boolean
  /** Invoked synchronously on click so browser user activation covers the
   * hidden file input's `.click()`. */
  onAttach?: () => void
  /** True while the buffered compose box is active instead of direct terminal typing. */
  composeSurface?: boolean
}) {
  const duxState = useDux()
  const accessoryBarVisible = mobileAccessoryBarVisible(duxState)
  const surfaceRow = surfaceSwitchRow(composeSurface)
  return (
    <>
      {attach ? (
        <DropdownMenuItem onClick={() => onAttach?.()}>
          <Paperclip />
          Attach a file…
        </DropdownMenuItem>
      ) : null}
      {surfaceSwitch ? (
        <DropdownMenuItem onClick={() => switchTypingSurface(surfaceRow.target)}>
          {surfaceRow.icon}
          {surfaceRow.label}
        </DropdownMenuItem>
      ) : null}
      {keysToggle ? (
        <DropdownMenuItem
          onClick={() => void setAccessoryBarVisibility(!accessoryBarVisible)}
        >
          {accessoryBarVisible ? <KeyboardOff /> : <Keyboard />}
          {keysToggleLabel(accessoryBarVisible)}
        </DropdownMenuItem>
      ) : null}
      {theaterExit ? (
        <DropdownMenuItem onClick={() => exitTheater()}>
          <Minimize2 />
          Leave theater mode
        </DropdownMenuItem>
      ) : null}
    </>
  )
}
