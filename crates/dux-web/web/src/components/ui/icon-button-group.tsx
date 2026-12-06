import { Fragment } from "react"

import { SimpleTooltip } from "@/components/SimpleTooltip"
import { purposeLook, type ButtonIcon, type ButtonSize } from "@/components/ui/action-button"
import { Button } from "@/components/ui/button"
import { ButtonGroup, ButtonGroupSeparator } from "@/components/ui/button-group"
import { cn } from "@/lib/utils"

/** One icon action of an `IconButtonGroup`. */
export interface IconAction {
  /** What the half says to a screen reader and in its tooltip. */
  label: string
  icon: ButtonIcon
  onClick: () => void
  disabled?: boolean
}

export interface IconButtonGroupProps {
  /** One action is one squared icon button; more are joined, a divider between each. */
  actions: readonly [IconAction, ...IconAction[]]
  size?: ButtonSize
  /** It floats over content that runs under it, such as a terminal's, so it
   * gets an opaque backing and a shadow to stay readable. */
  overContent?: boolean
}

// The halves share the outlined icon button's look; an outlined button's dark
// fill is translucent, so the backing is what makes it opaque over content.
const OVER_CONTENT = "dux-over-content-surface rounded-lg shadow-lg"

/** Icon actions side by side in one outlined shape, each half its own button with its own tooltip. */
export function IconButtonGroup({ actions, size = "md", overContent = false }: IconButtonGroupProps) {
  const look = purposeLook("standard", size, true)
  return (
    <ButtonGroup className={cn(overContent && OVER_CONTENT)}>
      {actions.map((action, index) => (
        // By place: two halves may share their words.
        <Fragment key={index}>
          {index > 0 ? <ButtonGroupSeparator aria-hidden /> : null}
          <SimpleTooltip content={action.label}>
            <Button
              variant={look.variant}
              size={look.size}
              className={look.className}
              aria-label={action.label}
              disabled={action.disabled}
              onClick={action.onClick}
            >
              <action.icon data-icon="inline-start" />
            </Button>
          </SimpleTooltip>
        </Fragment>
      ))}
    </ButtonGroup>
  )
}
