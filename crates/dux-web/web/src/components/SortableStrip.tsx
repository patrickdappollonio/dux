import {
  DndContext,
  MouseSensor,
  TouchSensor,
  closestCenter,
  useSensor,
  useSensors,
} from "@dnd-kit/core"
import type {
  DragEndEvent,
  MouseSensorOptions,
  SensorProps,
  TouchSensorOptions,
} from "@dnd-kit/core"
import { SortableContext, horizontalListSortingStrategy } from "@dnd-kit/sortable"
import { useLayoutEffect, useRef, type ReactNode } from "react"

import { MOUSE_DRAG_ACTIVATION, TOUCH_DRAG_ACTIVATION } from "@/lib/dragActivation"
import { SORT_MODIFIERS } from "@/lib/dragBounds"
import { moveItem, ordersMatch } from "@/lib/reorder"

// dnd-kit exposes no imperative cancel API outside sensors; sensors forward
// their cancel callback through this option so the strip can abort a drag.
interface CancelSink {
  onCancellable?: (cancel: () => void) => void
}

// Restricts mouse drags to the primary button: dnd-kit's MouseSensor accepts
// middle-click, which would drag before delivering middle-click-to-close.
class StripMouseSensor extends MouseSensor {
  static activators = [
    {
      eventName: "onMouseDown" as const,
      handler: (
        { nativeEvent }: { nativeEvent: MouseEvent },
        { onActivation }: MouseSensorOptions,
      ) => {
        if (nativeEvent.button !== 0) return false
        onActivation?.({ event: nativeEvent })
        return true
      },
    },
  ]

  constructor(props: SensorProps<MouseSensorOptions & CancelSink>) {
    super(props)
    props.options.onCancellable?.(props.onCancel)
  }
}

class StripTouchSensor extends TouchSensor {
  constructor(props: SensorProps<TouchSensorOptions & CancelSink>) {
    super(props)
    props.options.onCancellable?.(props.onCancel)
  }
}

export function SortableStrip({
  ids,
  onReorder,
  disabled = false,
  children,
}: {
  /** The pills' ids in their displayed order. */
  ids: string[]
  /** Called with the complete new order when a drop changes it. */
  onReorder: (next: string[]) => void
  /** No pill drags, a drag in flight is cancelled, and nothing is reordered. */
  disabled?: boolean
  children: ReactNode
}) {
  const cancelRef = useRef<(() => void) | null>(null)
  const onCancellable = (cancel: () => void) => {
    cancelRef.current = cancel
  }
  const settled = () => {
    cancelRef.current = null
  }
  const sensors = useSensors(
    useSensor(StripMouseSensor, { activationConstraint: MOUSE_DRAG_ACTIVATION, onCancellable }),
    useSensor(StripTouchSensor, { activationConstraint: TOUCH_DRAG_ACTIVATION, onCancellable }),
  )

  // dnd-kit's disabled prop does not abort an active drag; cancel it now or
  // releasing after re-enabling would still commit the reorder.
  useLayoutEffect(() => {
    if (!disabled) return
    const cancel = cancelRef.current
    cancelRef.current = null
    cancel?.()
  }, [disabled])

  function handleDragEnd({ active, over }: DragEndEvent) {
    settled()
    if (disabled || !over || active.id === over.id) return
    const next = moveItem(ids, String(active.id), String(over.id))
    if (!ordersMatch(ids, next)) onReorder(next)
  }

  return (
    <DndContext
      sensors={sensors}
      modifiers={SORT_MODIFIERS}
      collisionDetection={closestCenter}
      onDragEnd={handleDragEnd}
      onDragCancel={settled}
      onDragAbort={settled}
    >
      <SortableContext
        items={ids}
        strategy={horizontalListSortingStrategy}
        disabled={disabled}
      >
        {children}
      </SortableContext>
    </DndContext>
  )
}
