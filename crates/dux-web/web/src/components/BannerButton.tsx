import { purposeLook, type ButtonIcon } from "@/components/ui/action-button"
import { Button } from "@/components/ui/button"

import { BANNER_CONTROL_BOX } from "./ellipsisPlacements"

/** An icon control in a banner strip, beside the banner's `⋯`: as tall as the
 * strip, squared to its edge, and in the strip's own tone. */
export function BannerButton({
  icon: Icon,
  label,
  onClick,
}: {
  icon: ButtonIcon
  /** What it says to a screen reader. */
  label: string
  onClick: () => void
}) {
  // The family's purpose and size; the strip owns the box it shares with its `⋯`.
  const look = purposeLook("quiet", "lg", true)
  return (
    <Button variant={look.variant} size={look.size} aria-label={label} className={BANNER_CONTROL_BOX} onClick={onClick}>
      <Icon />
    </Button>
  )
}
