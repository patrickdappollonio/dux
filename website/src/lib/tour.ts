/**
 * The home page's recorded tour of the terminal UI: its format and the pure steps
 * that turn it into rows of HTML. `tools/preview-env/tour/record.sh` writes the
 * recording (`src/data/tour.json`); `Tour.astro` renders its still at build time
 * and plays it in the browser with the same functions.
 */

/** A row of cells as alternating style indices and text: `[style, text, style, text, ...]`. */
export type Runs = Array<number | string>;

/** A rectangle of the recording's screen: columns `c0..c1-1` and rows `r0..r1-1`. */
export interface Cut {
  c0: number;
  c1: number;
  r0: number;
  r1: number;
}

/** A cell position, `[column, row]`, counted from 0. */
export type Cursor = [number, number];

/** Milliseconds after the previous frame, the rows that changed, and the cursor when shown. */
export type Frame = [delay: number, rows: Array<[row: number, runs: Runs]>, cursor: Cursor | null];

/** A foreground and a background colour (null is the terminal's own) and the flags below. */
export type Style = [fg: string | null, bg: string | null, flags: number];

export const BOLD = 1;
export const ITALIC = 2;
export const UNDERLINE = 4;
export const STRIKE = 8;

export interface Tour {
  format: 1;
  columns: number;
  rows: number;
  background: string;
  foreground: string;
  /** Milliseconds from the first frame to the last. */
  duration: number;
  /** How long the last frame holds before the tour starts again. */
  endHold: number;
  /** The frame shown before the tour plays. */
  poster: number;
  styles: Style[];
  /** The first frame lists every row; each later one only the rows that changed. */
  frames: Frame[];
}

/** Why `tour` cannot be played, or null when it can. */
export function tourProblem(tour: Tour): string | null {
  if (tour.format !== 1) return `unknown format ${String(tour.format)}`;
  if (!tour.frames.length) return "it has no frames";
  if (!tour.frames[tour.poster]) return `its poster frame ${tour.poster} does not exist`;
  if (tour.frames[0][1].length !== tour.rows) return "its first frame does not list every row";
  for (const [index, [delay, rows, cursor]] of tour.frames.entries()) {
    if (!(delay >= 0)) return `frame ${index} has a negative delay`;
    for (const [row, runs] of rows) {
      if (!(row >= 0 && row < tour.rows)) return `frame ${index} changes row ${row}, outside the screen`;
      let width = 0;
      for (let at = 0; at < runs.length; at += 2) {
        if (!tour.styles[runs[at] as number]) return `frame ${index} row ${row} names a style that does not exist`;
        width += Array.from(runs[at + 1] as string).length;
      }
      if (width > tour.columns) return `frame ${index} row ${row} is ${width} cells wide`;
    }
    if (cursor && !(cursor[0] < tour.columns && cursor[1] < tour.rows)) {
      return `frame ${index} puts the cursor outside the screen`;
    }
  }
  return null;
}

/** When each frame shows, in milliseconds from the first. */
export function frameTimes(tour: Tour): number[] {
  let at = 0;
  return tour.frames.map(([delay]) => (at += delay));
}

/** The screen after frames 0 through `index`, as one `Runs` per row. */
export function screenAt(tour: Tour, index: number): Runs[] {
  const screen: Runs[] = Array.from({ length: tour.rows }, () => []);
  for (let i = 0; i <= index; i++) applyFrame(screen, tour.frames[i]);
  return screen;
}

/** Apply one frame to `screen` and return the rows it changed. */
export function applyFrame(screen: Runs[], frame: Frame): number[] {
  return frame[1].map(([row, runs]) => {
    screen[row] = runs;
    return row;
  });
}

/** The plain text of a row, for tests and checks. */
export function rowText(runs: Runs): string {
  return runs.filter((_, at) => at % 2 === 1).join("");
}

const escapeHtml = (text: string) =>
  text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");

/**
 * The block characters, drawn as a cell's background rather than a glyph: a glyph's
 * edge and a neighbouring row's background meet at a fraction of a pixel and leave a
 * hairline, two backgrounds do not. `blockCss` holds the class each one gets.
 */
const BLOCK_CLASSES: Record<string, string> = {
  "█": "bf",
  "▀": "bu",
  "▄": "bd",
  "▌": "bl",
  "▐": "br",
  "▍": "bl3",
  "▎": "bl2",
  "▏": "bl1",
};

/**
 * A row as HTML spans, one per run of a style, classed `s<style>`, each placed at its
 * own column: `--c` is where it starts and `--n` how many cells it spans, so a face
 * whose advance a browser rounds cannot push a later run off its column. A run of a
 * block character is one blank span of its block's class; `cursorColumn` gets a `cur`
 * span of its own. Blanks in the terminal's own colours draw nothing and are left out.
 */
export function rowHtml(runs: Runs, cursorColumn: number | null = null): string {
  let html = "";
  const piece = (column: number, text: string, classes: string) => {
    if (!classes && /^ *$/.test(text)) return;
    const cells = Array.from(text).length;
    html += `<span${classes ? ` class="${classes}"` : ""} style="--c:${column};--n:${cells}">${escapeHtml(text)}</span>`;
  };
  let column = 0;
  for (let at = 0; at < runs.length; at += 2) {
    const style = runs[at] as number;
    const styleClass = style === 0 ? "" : `s${style}`;
    let start = column;
    let text = "";
    let textBlock = "";
    const flush = () => {
      if (text) piece(start, text, [styleClass, textBlock].filter(Boolean).join(" "));
      text = "";
    };
    for (const character of Array.from(runs[at + 1] as string)) {
      const block = BLOCK_CLASSES[character] ?? "";
      if (column === cursorColumn) {
        flush();
        piece(column, block ? " " : character, [styleClass, block, "cur"].filter(Boolean).join(" "));
        start = column + 1;
      } else {
        if (block !== textBlock) {
          flush();
          start = column;
        }
        textBlock = block;
        text += block ? " " : character;
      }
      column += 1;
    }
    flush();
  }
  if (cursorColumn !== null && cursorColumn >= column) piece(cursorColumn, " ", "cur");
  return html;
}

/** The backgrounds that draw the block characters, scoped under `scope`. */
export function blockCss(scope: string): string {
  // A block that reaches its cell's top or bottom laps half a pixel over that edge, so
  // it meets the row beside it without a hairline.
  const fill = (gradient: string, lap = "none") =>
    `background-image:linear-gradient(${gradient});box-shadow:${lap}`;
  return [
    ["bf", fill("currentColor,currentColor", "0 -.5px currentColor,0 .5px currentColor")],
    ["bu", fill("currentColor 50%,transparent 50%", "0 -.5px currentColor")],
    ["bd", fill("transparent 50%,currentColor 50%", "0 .5px currentColor")],
    ["bl", fill("to right,currentColor 50%,transparent 50%")],
    ["br", fill("to right,transparent 50%,currentColor 50%")],
    ["bl3", fill("to right,currentColor 37.5%,transparent 37.5%")],
    ["bl2", fill("to right,currentColor 25%,transparent 25%")],
    ["bl1", fill("to right,currentColor 12.5%,transparent 12.5%")],
  ]
    .map(([name, rule]) => `${scope} .${name}{${rule}}`)
    .join("");
}

/** The CSS for every style class, scoped under `scope`. */
export function styleCss(tour: Tour, scope: string): string {
  return tour.styles
    .map(([fg, bg, flags], index) => {
      if (index === 0) return "";
      const rules = [
        fg ? `color:${fg}` : "",
        // The shadows lap each background half a pixel over its neighbours in the row,
        // so two runs that meet at a fraction of a pixel leave no hairline between them.
        bg ? `background-color:${bg};box-shadow:.5px 0 ${bg},-.5px 0 ${bg}` : "",
        flags & BOLD ? "font-weight:700" : "",
        flags & ITALIC ? "font-style:italic" : "",
        flags & (UNDERLINE | STRIKE)
          ? `text-decoration:${[flags & UNDERLINE ? "underline" : "", flags & STRIKE ? "line-through" : ""].filter(Boolean).join(" ")}`
          : "",
      ].filter(Boolean);
      return rules.length ? `${scope} .s${index}{${rules.join(";")}}` : "";
    })
    .join("");
}

/** The index of the frame on screen `ms` into the recording, given each frame's time. */
export function frameAt(times: number[], ms: number): number {
  let index = 0;
  while (index + 1 < times.length && times[index + 1] <= ms) index += 1;
  return index;
}

/** The faces the site's own copies of the terminal UI draw in, declared in `styles/tour-faces.css`. */
export const TOUR_FACES = '"Dux Tour Symbols", "Dux Tour Mono", "Dux Tour Fill", ui-monospace, monospace';

/**
 * The CSS for a grid of the recording's rows under `scope`: each row a `.tr` of spans
 * that `rowHtml` placed, the grid `--cols` cells wide and `--rows` rows high, shifted
 * left by `--c0` cells so a grid can show a rectangle cut from the screen. A cell is
 * 0.6em wide and a row the face's own 1.32em, so the grid's size follows its font size.
 */
export function gridCss(tour: Tour, scope: string, faces: string = TOUR_FACES): string {
  return [
    `${scope}{position:relative;overflow:hidden;width:calc(var(--cols)*.6em);height:calc(var(--rows)*1.32em);font-family:${faces};line-height:1.32;white-space:pre;font-kerning:none;font-variant-ligatures:none;color:${tour.foreground}}`,
    `${scope} .tr{position:relative;height:1.32em;left:calc(var(--c0,0)*-.6em)}`,
    `${scope} .tr span{position:absolute;top:0;left:calc(var(--c)*.6em);width:calc(var(--n)*.6em);height:100%}`,
    `${scope} .cur{background:${tour.foreground};color:${tour.background}}`,
    styleCss(tour, scope),
    blockCss(scope),
  ].join("");
}
