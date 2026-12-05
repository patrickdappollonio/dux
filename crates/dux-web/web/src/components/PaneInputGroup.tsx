import { InputMenuItems } from "@/components/InputMenuItems"
import {
  DropdownMenuGroup,
  DropdownMenuLabel,
  DropdownMenuSeparator,
} from "@/components/ui/dropdown-menu"
import { useAttachCapability } from "@/lib/attachRegistry"
import { MENU_GROUP_LABELS } from "@/lib/menuGroupLabels"
import { useIsMobile } from "@/hooks/use-mobile"
import { usePaneInputGroup } from "@/lib/paneInputGroup"

// Menu group for a pane's virtual-input controls and file attachment, driven
// by what the mounted input-owning pane publishes for `ptyIds`.
export function PaneInputGroup({
  ptyIds,
  trailingSeparator = true,
}: {
  // Single mounted PTY id for a pane surface, or all candidate PTY ids for a
  // sidebar row.
  ptyIds: string[]
  trailingSeparator?: boolean
}) {
  const gates = usePaneInputGroup(ptyIds)
  const isMobile = useIsMobile()
  const attachToPane = useAttachCapability(ptyIds)
  const attach = attachToPane !== null
  // Phone surfaces render the keys toggle in PaneActionCluster instead.
  const keysToggle = (gates?.keysToggle ?? false) && !isMobile
  const surfaceSwitch = gates?.surfaceSwitch ?? false
  if (!attach && !surfaceSwitch && !keysToggle) return null
  return (
    <>
      {/* DropdownMenuLabel reads group context and throws outside DropdownMenuGroup. */}
      <DropdownMenuGroup>
        <DropdownMenuLabel>{MENU_GROUP_LABELS.input}</DropdownMenuLabel>
        <InputMenuItems
          attach={attach}
          surfaceSwitch={surfaceSwitch}
          composeSurface={gates?.composeSurface ?? false}
          keysToggle={keysToggle}
          onAttach={() => attachToPane?.()}
        />
      </DropdownMenuGroup>
      {trailingSeparator ? <DropdownMenuSeparator /> : null}
    </>
  )
}
