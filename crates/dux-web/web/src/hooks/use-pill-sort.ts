import { useSortable } from "@dnd-kit/sortable"
import type { CSSProperties } from "react"

/** Sortable props for a tab pill inside `SortableStrip`; omits `useSortable`'s
 * `attributes` on purpose so its drag-handle role does not replace `role="tab"`. */
export function usePillSort(id: string): {
  setNodeRef: (node: HTMLElement | null) => void
  style: CSSProperties
  listeners: ReturnType<typeof useSortable>["listeners"]
  isDragging: boolean
} {
  const { listeners, setNodeRef, transform, transition, isDragging } = useSortable({ id })
  return {
    setNodeRef,
    listeners,
    isDragging,
    style: {
      transform: transform ? `translate3d(${Math.round(transform.x)}px, 0, 0)` : undefined,
      transition,
      opacity: isDragging ? 0.6 : undefined,
    },
  }
}
