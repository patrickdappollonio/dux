import { SimpleTooltip } from "@/components/SimpleTooltip"

export function UnsavedDot() {
  return (
    <>
      <SimpleTooltip content="Unsaved changes">
        <span className="shrink-0 text-primary" aria-hidden="true">
          ●
        </span>
      </SimpleTooltip>
      <span className="sr-only">unsaved changes</span>
    </>
  )
}
