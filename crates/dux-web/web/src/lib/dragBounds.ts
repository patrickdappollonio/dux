import type { Modifier } from "@dnd-kit/core"

interface Box {
  top: number
  left: number
  right: number
  bottom: number
}

// Clamps dragged rows inside their scroll container so the transformed row does
// not expand overflow and cause dnd-kit autoscroll to run away past the list end.

function clampAxis(delta: number, start: number, end: number, low: number, high: number): number {
  const min = low - start
  const max = high - end
  // A box larger than the bounds cannot fit: it keeps its leading edge in.
  if (min > max) return min
  return Math.min(Math.max(delta, min), max)
}

export function rowDragTransform(transform: { y: number } | null): string | undefined {
  return transform ? `translate3d(0, ${Math.round(transform.y)}px, 0)` : undefined
}

export function clampToBounds<T extends { x: number; y: number }>(
  transform: T,
  rect: Box,
  bounds: Box,
): T {
  return {
    ...transform,
    x: clampAxis(transform.x, rect.left, rect.right, bounds.left, bounds.right),
    y: clampAxis(transform.y, rect.top, rect.bottom, bounds.top, bounds.bottom),
  }
}

export const restrictToScrollContainer: Modifier = ({
  transform,
  draggingNodeRect,
  scrollableAncestorRects,
}) => {
  const bounds = scrollableAncestorRects[0]
  if (!draggingNodeRect || !bounds) return transform
  return clampToBounds(transform, draggingNodeRect, bounds)
}

export const SORT_MODIFIERS: Modifier[] = [restrictToScrollContainer]
