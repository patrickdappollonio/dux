// Split mouse/touch sensors because @dnd-kit's PointerSensor shares one constraint;
// touch holds between scroll (~200ms) and long-press (~500ms) with `touch-manipulation`.

export const MOUSE_DRAG_ACTIVATION = { distance: 6 } as const

export const TOUCH_DRAG_ACTIVATION = { delay: 300, tolerance: 8 } as const
