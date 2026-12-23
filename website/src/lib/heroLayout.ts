/**
 * Where the hero's windows float and how they move: pure numbers, so the layout and
 * its rules are tested without a browser. `heroStage.ts` turns them into transforms.
 */

export type PaneKey = "palette" | "web" | "tui" | "roster" | "changes" | "phone" | "conversation" | "agents";

/** The width from which the hero shows its windows; below it the hero shows a still. */
export const STAGE_MIN_WIDTH = 1024;

export interface Placement {
  /**
   * The side of the text the window floats on: to its right, or under it and off the
   * screen's left edge, where it only balances the scene and must not compete with the words.
   */
  side: "right" | "left";
  /**
   * Left edge: on the right, as a fraction of the windows' area to the right of the text; on
   * the left, in pixels from the stage's left edge, below 0 past it.
   */
  x: number;
  /** Top edge, as a fraction of the stage's height. */
  y: number;
  /** Depth in pixels: below 0 is further away. */
  z: number;
  /** Turn about the vertical and the horizontal axis, in degrees. */
  ry: number;
  rx: number;
  /** How much of the window shows, 1 for all of it. */
  opacity: number;
}

/**
 * How much shows of the windows on the left, which the scrim dims further: enough that the
 * scene reads as running past the left edge too, never enough to compete with the words.
 */
export const LEFT_WINDOWS_OPACITY = 0.78;

/**
 * The terminal UI window's top, as a fraction of the stage's height: the lower, the more shows
 * of the web UI window behind it. The agents list under it follows, its heading kept in view.
 */
export const TUI_TOP = 0.27;

/**
 * The order they arrive in. On the right, the palette, the window nearest the text, is the
 * furthest away and the faintest, so it never competes with the words.
 */
export const PLACEMENTS: Record<PaneKey, Placement> = {
  palette: { side: "right", x: 0.02, y: 0.03, z: -620, ry: 8, rx: 6, opacity: 0.35 },
  web: { side: "right", x: 0.4, y: 0.02, z: -340, ry: -18, rx: 5, opacity: 0.9 },
  roster: { side: "right", x: 0.02, y: TUI_TOP + 0.4, z: -200, ry: 12, rx: -4, opacity: 0.8 },
  tui: { side: "right", x: 0.08, y: TUI_TOP, z: 0, ry: -14, rx: 3, opacity: 1 },
  changes: { side: "right", x: 0.7, y: 0.16, z: 150, ry: -22, rx: 2, opacity: 1 },
  phone: { side: "right", x: 0.72, y: 0.46, z: 190, ry: -16, rx: -2, opacity: 1 },
  conversation: { side: "left", x: -70, y: 0.08, z: 0, ry: 18, rx: 4, opacity: LEFT_WINDOWS_OPACITY },
  agents: { side: "left", x: -90, y: 0.455, z: -80, ry: 14, rx: -3, opacity: LEFT_WINDOWS_OPACITY },
};

export const PANE_ORDER = Object.keys(PLACEMENTS) as PaneKey[];

export interface Stage {
  width: number;
  height: number;
  /** Where the text column ends, from the stage's left edge. */
  textRight: number;
}

/** How far the windows' area reaches under the text column's right edge. */
export const UNDER_TEXT = 40;

/** The widest the windows' area grows. */
export const MAX_AREA = 960;

/** The windows' area: from a little under the text's right edge to the stage's right edge. */
export function area(stage: Stage): { left: number; width: number; scale: number } {
  const left = Math.max(0, stage.textRight - UNDER_TEXT);
  // The set of windows is drawn for an area about 860 pixels wide and grows and shrinks
  // with it, up to a width past which it would only spread out and leave the screen.
  const width = Math.max(1, Math.min(MAX_AREA, stage.width - left));
  const scale = Math.min(MAX_AREA / 860, Math.max(0.62, width / 860));
  return { left, width, scale };
}

/** How far a window has arrived, from 0 to 1, `seconds` after the windows started to fly in. */
export function arrival(seconds: number, index: number): number {
  const t = Math.min(1, Math.max(0, (seconds - index * 0.12) / 1.1));
  return 1 - (1 - t) ** 3;
}

export interface PaneFrame {
  transform: string;
  opacity: number;
}

/**
 * One window's transform at `seconds` into its flight: it comes in from deep behind,
 * then bobs and sways a little. `still` is the resting place, with nothing moving.
 */
export function paneFrame(key: PaneKey, stage: Stage, seconds: number, still: boolean): PaneFrame {
  const place = PLACEMENTS[key];
  const index = PANE_ORDER.indexOf(key);
  const { left, width, scale } = area(stage);
  const arrived = still ? 1 : arrival(seconds, index);
  const phase = index * 1.7;
  const bob = still ? 0 : Math.sin(seconds * 0.6 + phase) * 8;
  const sway = still ? 0 : Math.sin(seconds * 0.35 + phase) * 2;
  // The set is scaled about the area's left edge, so a window on the left is put where,
  // scaled, it starts `x` pixels from the stage's edge.
  const x = place.side === "right" ? left + place.x * width : left + (place.x - left) / scale;
  const y = place.y * stage.height + bob;
  const z = place.z - (1 - arrived) * 1400;
  return {
    transform: `translate3d(${x.toFixed(1)}px, ${y.toFixed(1)}px, ${z.toFixed(1)}px) rotateY(${(place.ry + sway).toFixed(2)}deg) rotateX(${place.rx}deg)`,
    opacity: Number((arrived * place.opacity).toFixed(3)),
  };
}

/** How often, at most, the windows on the left are drawn again, in milliseconds: too faint to see each change. */
export const FAINT_DRAW_MS = 500;

/**
 * How often, at most, a window on the left is moved once it has arrived, in seconds: it drifts
 * by half a pixel in that time, too little to see, and a window left where it is costs a
 * frame less than one moved.
 */
export const LEFT_STEP_SECONDS = 0.1;

/**
 * Whether a window is moved on a frame `seconds` into its flight, when it was last moved at
 * `lastMoved` on the same clock: those on the left move less often once they have arrived.
 */
export function moveDue(key: PaneKey, seconds: number, lastMoved: number): boolean {
  if (PLACEMENTS[key].side === "right") return true;
  if (arrival(seconds, PANE_ORDER.indexOf(key)) < 1) return true;
  return seconds - lastMoved >= LEFT_STEP_SECONDS;
}

/** Where the tilt's pointer is a frame later: a little nearer the real pointer, so the tilt eases after it. */
export function easeTowards(eased: { x: number; y: number }, pointer: { x: number; y: number }): { x: number; y: number } {
  return { x: eased.x + (pointer.x - eased.x) * 0.06, y: eased.y + (pointer.y - eased.y) * 0.06 };
}

/** The tilt of the whole set of windows towards the pointer, from -0.5 to 0.5 across the hero. */
export function tilt(pointerX: number, pointerY: number): string {
  return `rotateY(${(pointerX * 6).toFixed(2)}deg) rotateX(${(-pointerY * 4).toFixed(2)}deg)`;
}
