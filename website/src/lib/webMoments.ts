/**
 * The web UI at each moment of the terminal UI recording, as the hero shows it beside the
 * recording: the first moment's markup whole and every moment as the edits that turn the
 * first into it, since moments differ in a few rows of a page that is otherwise the same.
 * `scripts/render-figure.mjs` writes them at build time; the hero applies them in a browser.
 */
import type { Cut } from "./tour";

/** Replace `base.slice(start, end)` with `text`; a patch's edits are in order and do not overlap. */
export type Edit = [start: number, end: number, text: string];

export interface WebMoments {
  base: string;
  moments: Array<{ at: number; edits: Edit[] }>;
  /** The part of the recording's screen the page's terminal shows. */
  cut: Cut;
  /** From when the recording shows a diff where the page's terminal keeps what it had. */
  diffAt: number;
}

/** Markup split into tags and the text between them, which an edit never cuts through. */
export function tokens(html: string): string[] {
  return html.match(/<[^>]*>|[^<]+/g) ?? [];
}

/** The edits that turn `base` into `target`, by the longest run of tokens the two share. */
export function editsFrom(base: string, target: string): Edit[] {
  const a = tokens(base);
  const b = tokens(target);
  const width = b.length + 1;
  // keep[i * width + j]: the longest common run of a[i..] and b[j..].
  const keep = new Uint32Array((a.length + 1) * width);
  for (let i = a.length - 1; i >= 0; i--) {
    for (let j = b.length - 1; j >= 0; j--) {
      keep[i * width + j] =
        a[i] === b[j]
          ? keep[(i + 1) * width + j + 1] + 1
          : Math.max(keep[(i + 1) * width + j], keep[i * width + j + 1]);
    }
  }
  const edits: Edit[] = [];
  let offset = 0;
  let i = 0;
  let j = 0;
  let open: Edit | null = null;
  const close = () => {
    if (open) edits.push(open);
    open = null;
  };
  while (i < a.length || j < b.length) {
    if (i < a.length && j < b.length && a[i] === b[j]) {
      close();
      offset += a[i].length;
      i++;
      j++;
    } else if (j < b.length && (i === a.length || keep[i * width + j + 1] >= keep[(i + 1) * width + j])) {
      open ??= [offset, offset, ""];
      open[2] += b[j];
      j++;
    } else {
      open ??= [offset, offset, ""];
      offset += a[i].length;
      open[1] = offset;
      i++;
    }
  }
  close();
  return edits;
}

/** `base` with `edits` made. */
export function applyEdits(base: string, edits: Edit[]): string {
  let out = "";
  let at = 0;
  for (const [start, end, text] of edits) {
    out += base.slice(at, start) + text;
    at = end;
  }
  return out + base.slice(at);
}

/** The index of the moment that holds `ms` into the recording. */
export function momentAt(moments: WebMoments["moments"], ms: number): number {
  let index = 0;
  while (index + 1 < moments.length && moments[index + 1].at <= ms) index += 1;
  return index;
}
