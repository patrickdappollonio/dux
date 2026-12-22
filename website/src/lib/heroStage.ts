/**
 * The hero's windows: the terminal UI recording the demo below plays, drawn whole and in
 * cuts (the agents list, the changes list), the web UI on a computer and on a phone over
 * the same workspace in step with it, and a screenshot of the command palette, floating
 * in 3D beside the headline. Loaded only where the windows show (`STAGE_MIN_WIDTH`), after
 * the page; under reduced motion every window rests in its place and nothing moves.
 */
import { createTourPlayer } from "./tourPlayer";
import { gridCss, rowHtml, type Cursor, type Runs, type Tour } from "./tour";
import { applyEdits, momentAt, type WebMoments } from "./webMoments";
import { buildFlapShape } from "@/lib/flapShape";
import { FLAP_FILL_VAR } from "@/lib/theaterFlight";
import { paneFrame, PANE_ORDER, STAGE_MIN_WIDTH, area, tilt, type PaneKey, type Stage } from "./heroLayout";

/** A rectangle of the recording's screen: columns c0..c1-1 and rows r0..r1-1. */
interface Cut {
  c0: number;
  c1: number;
  r0: number;
  r1: number;
}

/** The agent's output, inside the recording's centre pane, as the web UI shows it. */
const OUTPUT: Cut = { c0: 30, c1: 110, r0: 2, r1: 31 };

/** The part of the agent's output a phone's width holds. */
const PHONE_OUTPUT: Cut = { c0: 30, c1: 77, r0: 2, r1: 31 };

/**
 * The windows that show the recording, with the width of a cell in whole pixels, so a
 * run of text lands on its column, and the window is as wide as its grid.
 */
const GRIDS: Partial<Record<PaneKey, { cut: Cut; cell: number }>> = {
  tui: { cut: { c0: 0, c1: 144, r0: 0, r1: 36 }, cell: 4 },
  roster: { cut: { c0: 0, c1: 29, r0: 1, r1: 15 }, cell: 6 },
  changes: { cut: { c0: 111, c1: 144, r0: 1, r1: 8 }, cell: 6 },
};

/**
 * When the recording turns its centre pane into a diff. The web UI on a computer and on a
 * phone opens a diff elsewhere, so its terminals keep the agent's output from before it.
 */
const DIFF_AT = 19620;

const SCOPE = ".hero-grid";
// The web UI draws its terminal in the app's own faces, which its stylesheet declares.
const APP_FACES = '"Dux Mono Symbols", "Dux Mono", "Dux Mono Fill", ui-monospace, monospace';

interface GridView {
  draw(rows: Iterable<number>, screen: Runs[], cursor: Cursor | null, at: number): void;
}

/** A grid of `cut` in `el`, `cell` pixels to a column (else as its CSS says), drawing nothing from `until` on. */
function gridView(el: HTMLElement, cut: Cut, cell: number | null, until = Infinity): GridView {
  el.classList.add(SCOPE.slice(1));
  el.style.setProperty("--cols", String(cut.c1 - cut.c0));
  el.style.setProperty("--rows", String(cut.r1 - cut.r0));
  el.style.setProperty("--c0", String(cut.c0));
  if (cell !== null) el.style.fontSize = `${cell / 0.6}px`;
  const rows: HTMLElement[] = [];
  for (let r = cut.r0; r < cut.r1; r++) {
    const row = el.ownerDocument.createElement("div");
    row.className = "tr";
    el.appendChild(row);
    rows.push(row);
  }
  return {
    draw(changed, screen, cursor, at) {
      if (at >= until) return;
      for (const r of changed) {
        if (r < cut.r0 || r >= cut.r1) continue;
        rows[r - cut.r0].innerHTML = rowHtml(screen[r] ?? [], cursor && cursor[1] === r ? cursor[0] : null);
      }
    },
  };
}

const allRows = (tour: Tour) => Array.from({ length: tour.rows }, (_, row) => row);

/**
 * Draws the outline of the phone's action flap, which the app measures on screen and so
 * a page rendered at build time lacks; the markup is the app's (`MobileActionFlap.tsx`).
 */
function outlineFlap(doc: Document): void {
  const flap = doc.querySelector<HTMLElement>('[data-testid="mobile-action-flap"]');
  const box = flap?.getBoundingClientRect();
  const shape = box && buildFlapShape({ width: box.width, height: box.height });
  if (!flap || !shape) return;
  flap.insertAdjacentHTML(
    "afterbegin",
    `<svg aria-hidden="true" class="pointer-events-none absolute -z-10" width="${shape.width}" height="${shape.height}" viewBox="${shape.viewBox}" style="left:${shape.left}px;top:${shape.top}px">` +
      `<path d="${shape.fill}" fill="var(${FLAP_FILL_VAR})"></path>` +
      `<path d="${shape.stroke}" fill="none" stroke="var(--border)" stroke-width="1"></path></svg>`,
  );
}

interface MomentFrame {
  /** Fetches the frame's moments and waits for its page. */
  load(): Promise<void>;
  /** Puts the recording's terminal into the page, or hides the window when `load` failed. */
  start(tour: Tour): void;
  draw(rows: Iterable<number>, screen: Runs[], cursor: Cursor | null, at: number): void;
}

/**
 * A window whose page shows the web UI at each moment of the recording (`webMoments.ts`),
 * with `cut` of the recording drawn into its `data-hero-term` until the recording opens a diff.
 */
function momentFrame(
  frame: HTMLIFrameElement,
  src: string,
  cut: Cut,
  termCss: string,
  shown?: (doc: Document) => void,
): MomentFrame {
  let moments: WebMoments | null = null;
  let doc: Document | null = null;
  let term: HTMLElement | null = null;
  let view: GridView | null = null;
  let showing = -1;
  const pageReady = new Promise<Document | null>((resolve) => {
    const ready = () => resolve(frame.contentDocument?.getElementById("root") ? frame.contentDocument : null);
    if (frame.contentDocument?.readyState === "complete" && frame.contentDocument.getElementById("root")) ready();
    else frame.addEventListener("load", ready, { once: true });
  });
  const show = (at: number) => {
    if (!moments || !doc || !term) return;
    const index = momentAt(moments.moments, at);
    if (index === showing) return;
    showing = index;
    doc.getElementById("root")!.innerHTML = applyEdits(moments.base, moments.moments[index].edits);
    doc.querySelector("[data-hero-term]")?.appendChild(term);
    shown?.(doc);
  };
  return {
    async load() {
      const [loaded, page] = await Promise.all([
        fetch(src)
          .then((response) => (response.ok ? (response.json() as Promise<WebMoments>) : null))
          .catch(() => null),
        pageReady,
      ]);
      moments = loaded;
      doc = page;
    },
    start(tour) {
      if (!moments || !doc) {
        frame.closest<HTMLElement>("[data-pane]")!.hidden = true;
        return;
      }
      const style = doc.createElement("style");
      style.textContent = `${gridCss(tour, SCOPE, APP_FACES)}${SCOPE}{font-size:13px;${termCss}}`;
      doc.head.appendChild(style);
      term = doc.createElement("div");
      view = gridView(term, cut, null, DIFF_AT);
    },
    draw(rows, screen, cursor, at) {
      show(at);
      view?.draw(rows, screen, cursor, at);
    },
  };
}

export interface HeroStage {
  destroy(): void;
}

export function mountHeroStage(hero: HTMLElement): HeroStage | null {
  const stage = hero.querySelector<HTMLElement>("[data-hero-stage]");
  const template = hero.querySelector<HTMLTemplateElement>("template[data-hero-panes]");
  const column = hero.querySelector<HTMLElement>("[data-hero-column]");
  if (!stage || !template || !column) return null;
  stage.appendChild(template.content.cloneNode(true));
  const world = stage.querySelector<HTMLElement>("[data-world]")!;
  const panes = PANE_ORDER.map((key) => ({ key, el: stage.querySelector<HTMLElement>(`[data-pane="${key}"]`)! }));

  const desktop = matchMedia(`(min-width: ${STAGE_MIN_WIDTH}px)`);
  const reduced = matchMedia("(prefers-reduced-motion: reduce)");
  const views: GridView[] = [];
  const cleanups: Array<() => void> = [];
  const listen = <T extends EventTarget>(target: T, type: string, fn: EventListener, options?: AddEventListenerOptions) => {
    target.addEventListener(type, fn, options);
    cleanups.push(() => target.removeEventListener(type, fn, options));
  };

  for (const [key, grid] of Object.entries(GRIDS) as Array<[PaneKey, { cut: Cut; cell: number }]>) {
    const el = stage.querySelector<HTMLElement>(`[data-grid="${key}"]`)!;
    views.push(gridView(el, grid.cut, grid.cell));
  }

  // The stage's measurements, read once per resize rather than once per frame.
  let measured: Stage = { width: 1, height: 1, textRight: 0 };
  const measure = () => {
    const box = stage.getBoundingClientRect();
    measured = { width: box.width, height: box.height, textRight: column.getBoundingClientRect().right - box.left };
    const { left, width, scale } = area(measured);
    world.style.setProperty("--area-left", `${left}px`);
    world.style.transformOrigin = `${left}px 40%`;
    world.style.scale = String(scale);
    stage.style.perspectiveOrigin = `${left + width * 0.45}px 45%`;
    hero.style.setProperty("--hero-text-right", `${measured.textRight}px`);
  };
  const resize = new ResizeObserver(() => {
    measure();
    if (!playing) place(seconds);
  });
  resize.observe(stage);
  resize.observe(column);
  cleanups.push(() => resize.disconnect());
  measure();

  // The windows' own clock runs only while the recording plays, so they rest where they
  // are whenever it stops and carry on from there.
  let seconds = 0;
  let playing = false;
  let last = 0;
  let raf = 0;
  let pointer = { x: 0, y: 0 };
  let eased = { x: 0, y: 0 };
  const place = (at: number) => {
    const still = reduced.matches;
    for (const { key, el } of panes) {
      const frame = paneFrame(key, measured, at, still);
      el.style.transform = frame.transform;
      el.style.opacity = String(frame.opacity);
    }
    world.style.transform = still ? "" : tilt(eased.x, eased.y);
  };
  const loop = (now: number) => {
    seconds += Math.min(0.1, (now - last) / 1000);
    last = now;
    eased = { x: eased.x + (pointer.x - eased.x) * 0.06, y: eased.y + (pointer.y - eased.y) * 0.06 };
    place(seconds);
    raf = requestAnimationFrame(loop);
  };
  const run = (on: boolean) => {
    playing = on;
    cancelAnimationFrame(raf);
    if (on) {
      last = performance.now();
      raf = requestAnimationFrame(loop);
    } else {
      place(seconds);
    }
  };
  listen(hero, "pointermove", ((event: PointerEvent) => {
    const box = hero.getBoundingClientRect();
    pointer = { x: (event.clientX - box.left) / box.width - 0.5, y: (event.clientY - box.top) / box.height - 0.5 };
  }) as EventListener);
  listen(hero, "pointerleave", () => (pointer = { x: 0, y: 0 }));

  // The web UI on a computer and on a phone are figure pages filled with the workspace at
  // each moment of the recording; they hold no script, so this page writes into them.
  const frames = [
    momentFrame(stage.querySelector<HTMLIFrameElement>("iframe[data-web]")!, stage.dataset.momentsSrc!, OUTPUT, "margin:12px 16px"),
    momentFrame(stage.querySelector<HTMLIFrameElement>("iframe[data-phone]")!, stage.dataset.phoneMomentsSrc!, PHONE_OUTPUT, "margin:8px", outlineFlap),
  ];
  let lastScreen: { screen: Runs[]; cursor: Cursor | null; at: number } | null = null;

  const player = createTourPlayer({
    fetchTour: async (signal) => {
      const response = await fetch(stage.dataset.tourSrc!, { signal });
      if (!response.ok) throw new Error(`the recording answered ${response.status}`);
      return response.json();
    },
    requestFrame: (callback) => requestAnimationFrame(callback),
    cancelFrame: (id) => cancelAnimationFrame(id),
    now: () => performance.now(),
    draw: (rows, screen, cursor, at) => {
      lastScreen = { screen, cursor, at };
      const changed = [...rows];
      for (const view of views) view.draw(changed, screen, cursor, at);
      for (const frame of frames) frame.draw(changed, screen, cursor, at);
    },
    playingChanged: run,
    // The headline carries the meaning; with no recording there are no windows.
    unavailable: (reason) => {
      console.warn(`dux hero: ${reason}`);
      stage.hidden = true;
    },
    startAt: reduced.matches ? "poster" : "beginning",
  });

  void (async () => {
    const [snapshot] = await Promise.all([player.prepare(), ...frames.map((frame) => frame.load())]);
    if (!snapshot) return;
    const css = gridCss(snapshot.tour, SCOPE);
    const style = document.createElement("style");
    style.textContent = css;
    document.head.appendChild(style);
    cleanups.push(() => style.remove());
    for (const frame of frames) frame.start(snapshot.tour);

    const all = allRows(snapshot.tour);
    lastScreen ??= snapshot;
    const { screen, cursor, at } = lastScreen;
    for (const view of views) view.draw(all, screen, cursor, at);
    for (const frame of frames) frame.draw(all, screen, cursor, at);

    // The windows fly in once their text can be drawn in its own faces.
    await document.fonts.load('4px "Dux Tour Mono"', "a").catch(() => null);
    stage.classList.add("is-live");
    place(seconds);
    const follow = () => {
      void player.setShown(desktop.matches);
      void player.setReducedMotion(reduced.matches);
      void player.setTabVisible(!document.hidden);
      if (!playing) place(seconds);
    };
    const seen = new IntersectionObserver(([entry]) => void player.setInView(entry.isIntersecting), { threshold: 0.15 });
    seen.observe(hero);
    cleanups.push(() => seen.disconnect());
    listen(desktop, "change", follow);
    listen(reduced, "change", follow);
    listen(document, "visibilitychange", follow);
    follow();
  })();

  return {
    destroy() {
      cancelAnimationFrame(raf);
      void player.setInView(false);
      for (const cleanup of cleanups) cleanup();
    },
  };
}
