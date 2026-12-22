/**
 * Where the hero's windows float and how they move: pure numbers, so the layout and
 * its rules are tested without a browser. `heroStage.ts` turns them into transforms.
 */

export type PaneKey = "palette" | "web" | "tui" | "roster" | "changes" | "phone";

/** The width from which the hero shows its windows; below it the hero shows a still. */
export const STAGE_MIN_WIDTH = 1024;

export interface Placement {
  /** Left edge, as a fraction of the stage's width to the right of the text. */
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
 * Back to front, the order they are drawn and arrive in. The palette, the window nearest
 * the text, is the furthest away and the faintest, so it never competes with the words.
 */
export const PLACEMENTS: Record<PaneKey, Placement> = {
  palette: { x: 0.02, y: 0.03, z: -620, ry: 8, rx: 6, opacity: 0.35 },
  web: { x: 0.4, y: 0.02, z: -340, ry: -18, rx: 5, opacity: 0.9 },
  roster: { x: 0.02, y: 0.6, z: -200, ry: 12, rx: -4, opacity: 0.8 },
  tui: { x: 0.08, y: 0.21, z: 0, ry: -14, rx: 3, opacity: 1 },
  changes: { x: 0.7, y: 0.16, z: 150, ry: -22, rx: 2, opacity: 1 },
  phone: { x: 0.72, y: 0.46, z: 190, ry: -16, rx: -2, opacity: 1 },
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
  const { left, width } = area(stage);
  const arrived = still ? 1 : arrival(seconds, index);
  const phase = index * 1.7;
  const bob = still ? 0 : Math.sin(seconds * 0.6 + phase) * 8;
  const sway = still ? 0 : Math.sin(seconds * 0.35 + phase) * 2;
  const x = left + place.x * width;
  const y = place.y * stage.height + bob;
  const z = place.z - (1 - arrived) * 1400;
  return {
    transform: `translate3d(${x.toFixed(1)}px, ${y.toFixed(1)}px, ${z.toFixed(1)}px) rotateY(${(place.ry + sway).toFixed(2)}deg) rotateX(${place.rx}deg)`,
    opacity: Number((arrived * place.opacity).toFixed(3)),
  };
}

/** The tilt of the whole set of windows towards the pointer, from -0.5 to 0.5 across the hero. */
export function tilt(pointerX: number, pointerY: number): string {
  return `rotateY(${(pointerX * 6).toFixed(2)}deg) rotateX(${(-pointerY * 4).toFixed(2)}deg)`;
}
