/**
 * The hero's windows: the terminal UI recording the demo below plays, drawn whole and in
 * cuts (the agents list, the changes list), the web UI on a computer and on a phone over
 * the same workspace in step with it, and a screenshot of the command palette, floating
 * in 3D beside the headline, and two more cuts (the agent's conversation, the agents list)
 * faint under the words and past the screen's left edge. Loaded only where the windows show
 * (`STAGE_MIN_WIDTH`), after the page; under reduced motion every window rests in its place
 * and nothing moves. Each window appears when its own content is ready (`heroWindows.ts`)
 * and the recording waits for none of them.
 */
import { createTourPlayer } from "./tourPlayer";
import { gridCss, rowHtml, type Cursor, type Cut, type Runs, type Tour } from "./tour";
import { applyEdits, momentAt, type WebMoments } from "./webMoments";
import { buildFlapShape } from "@/lib/flapShape";
import { FLAP_FILL_VAR } from "@/lib/theaterFlight";
import { easeTowards, FAINT_DRAW_MS, moveDue, paneFrame, PANE_ORDER, PLACEMENTS, STAGE_MIN_WIDTH, area, tilt, type PaneKey, type Stage } from "./heroLayout";
import { createClock, drawAtMost, followConditions, followPointer, fromQuery, inView, tabShows, type ThrottleHost } from "./heroPlayback";
import { revealWhenReady, WINDOW_WAIT_MS, windowsFor } from "./heroWindows";

interface Grid {
  cut: Cut;
  cell: number;
}

/**
 * The windows that show the recording, with the width of a cell in whole pixels, so a
 * run of text lands on its column, and the window is as wide as its grid.
 */
const GRIDS: Partial<Record<PaneKey, Grid>> = {
  tui: { cut: { c0: 0, c1: 144, r0: 0, r1: 36 }, cell: 4 },
  roster: { cut: { c0: 0, c1: 29, r0: 1, r1: 15 }, cell: 6 },
  changes: { cut: { c0: 111, c1: 144, r0: 1, r1: 8 }, cell: 6 },
  conversation: { cut: { c0: 29, c1: 111, r0: 1, r1: 25 }, cell: 7 },
  agents: { cut: { c0: 0, c1: 29, r0: 1, r1: 34 }, cell: 6 },
};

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

/** The views of the windows that show the recording: those on the left drawn again seldom, the rest on every change. */
export function recordingViews(view: (key: PaneKey, grid: Grid) => GridView, host: ThrottleHost): { views: GridView[]; stop(): void } {
  const views: GridView[] = [];
  const stops: Array<() => void> = [];
  for (const [key, grid] of Object.entries(GRIDS) as Array<[PaneKey, Grid]>) {
    if (PLACEMENTS[key].side === "right") {
      views.push(view(key, grid));
      continue;
    }
    const seldom = drawAtMost(FAINT_DRAW_MS, host, view(key, grid).draw);
    stops.push(() => seldom.stop());
    views.push(seldom);
  }
  return { views, stop: () => stops.forEach((stop) => stop()) };
}

/** What the stage needs of a window's element. */
export interface PaneElement {
  hidden: boolean;
  style: { transform: string; opacity: string };
}

/**
 * The stage's windows. A window is placed from the second its own content was ready, on the
 * windows' clock; one whose content is not ready yet or was left out is not placed at all.
 */
export function createPanes(panes: Array<{ key: PaneKey; el: PaneElement }>) {
  const shownAt = new Map<PaneKey, number>();
  const omitted = new Set<PaneKey>();
  // When each window was last moved, on its own flight's clock. A frame of the running clock
  // may leave a faint window where it is; a resize, a reveal or a stop moves every window.
  const movedAt = new Map<PaneKey, number>();
  return {
    show(keys: Iterable<PaneKey>, seconds: number) {
      for (const key of keys) shownAt.set(key, seconds);
    },
    omit(keys: Iterable<PaneKey>) {
      for (const key of keys) {
        omitted.add(key);
        panes.find((pane) => pane.key === key)!.el.hidden = true;
      }
    },
    omitted: (key: PaneKey) => omitted.has(key),
    /** Puts each window shown where it is `seconds` into the windows' clock. */
    place(seconds: number, stage: Stage, still: boolean, frameOnly = false) {
      for (const { key, el } of panes) {
        const since = shownAt.get(key);
        if (since === undefined) continue;
        const flight = seconds - since;
        if (frameOnly && !moveDue(key, flight, movedAt.get(key) ?? -Infinity)) continue;
        movedAt.set(key, flight);
        const frame = paneFrame(key, stage, flight, still);
        el.style.transform = frame.transform;
        el.style.opacity = String(frame.opacity);
      }
    },
  };
}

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
  /** Fetches the frame's moments and waits for its page; resolves whether both arrived. */
  load(): Promise<boolean>;
  /** Puts the recording's terminal into the page. */
  start(tour: Tour): void;
  draw(rows: Iterable<number>, screen: Runs[], cursor: Cursor | null, at: number): void;
}

/**
 * A window whose page shows the web UI at each moment of the recording (`webMoments.ts`),
 * with the cut of the recording the moments name drawn into its `data-hero-term` until the
 * recording opens a diff, which the moments name too.
 */
function momentFrame(
  frame: HTMLIFrameElement,
  src: string,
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
      return !!(moments && doc);
    },
    start(tour) {
      if (!moments || !doc) return;
      const style = doc.createElement("style");
      style.textContent = `${gridCss(tour, SCOPE, APP_FACES)}${SCOPE}{font-size:13px;${termCss}}`;
      doc.head.appendChild(style);
      term = doc.createElement("div");
      view = gridView(term, moments.cut, null, moments.diffAt);
    },
    draw(rows, screen, cursor, at) {
      show(at);
      view?.draw(rows, screen, cursor, at);
    },
  };
}

/** Whether `img` has a picture to show, once the browser has settled it. */
function imageReady(img: HTMLImageElement): Promise<boolean> {
  return new Promise((resolve) => {
    if (img.complete) resolve(img.naturalWidth > 0);
    else {
      img.addEventListener("load", () => resolve(true), { once: true });
      img.addEventListener("error", () => resolve(false), { once: true });
    }
  });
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
  for (const { key, el } of panes) el.dataset.side = PLACEMENTS[key].side;

  const desktop = matchMedia(`(min-width: ${STAGE_MIN_WIDTH}px)`);
  const reduced = matchMedia("(prefers-reduced-motion: reduce)");
  const cleanups: Array<() => void> = [];
  let destroyed = false;

  const recordingWindows = recordingViews((key, grid) => gridView(stage.querySelector<HTMLElement>(`[data-grid="${key}"]`)!, grid.cut, grid.cell), {
    now: () => performance.now(),
    later(fn, ms) {
      const timer = setTimeout(fn, ms);
      return () => clearTimeout(timer);
    },
  });
  const views = recordingWindows.views;
  cleanups.push(() => recordingWindows.stop());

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
    if (!clock.running) place();
  });
  resize.observe(stage);
  resize.observe(column);
  cleanups.push(() => resize.disconnect());
  measure();

  const windowsOnStage = createPanes(panes);
  let pointer = { x: 0, y: 0 };
  let eased = { x: 0, y: 0 };
  const place = (frameOnly = false) => {
    const still = reduced.matches;
    windowsOnStage.place(clock.seconds, measured, still, frameOnly);
    world.style.transform = still ? "" : tilt(eased.x, eased.y);
  };
  const clock = createClock(
    { requestFrame: (callback) => requestAnimationFrame(callback), cancelFrame: (id) => cancelAnimationFrame(id), now: () => performance.now() },
    () => {
      eased = easeTowards(eased, pointer);
      place(true);
    },
  );
  cleanups.push(() => clock.run(false));
  cleanups.push(
    followPointer(
      hero,
      fromQuery(reduced),
      (event) => {
        const box = hero.getBoundingClientRect();
        pointer = { x: (event.clientX - box.left) / box.width - 0.5, y: (event.clientY - box.top) / box.height - 0.5 };
      },
      () => (pointer = { x: 0, y: 0 }),
    ),
  );

  // The web UI on a computer and on a phone are figure pages filled with the workspace at
  // each moment of the recording; they hold no script, so this page writes into them.
  const web = momentFrame(stage.querySelector<HTMLIFrameElement>("iframe[data-web]")!, stage.dataset.momentsSrc!, "margin:12px 16px");
  const phone = momentFrame(stage.querySelector<HTMLIFrameElement>("iframe[data-phone]")!, stage.dataset.phoneMomentsSrc!, "margin:8px", outlineFlap);
  const frames = [web, phone];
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
    playingChanged: (playing) => {
      clock.run(playing);
      if (!playing) place();
    },
    // The headline carries the meaning; with no recording there are no windows.
    unavailable: (reason) => {
      console.warn(`dux hero: ${reason}`);
      stage.hidden = true;
    },
    startAt: reduced.matches ? "poster" : "beginning",
  });

  // What each window waits for, and nothing more: the recording's windows wait for the
  // recording and its typeface, each web page for its moments, its page and the recording,
  // the palette for its picture. None waits for another.
  let recorded: Awaited<ReturnType<typeof player.prepare>> = null;
  const recording = player.prepare().then((snapshot) => {
    if (!snapshot || destroyed) return null;
    recorded = snapshot;
    const style = document.createElement("style");
    style.textContent = gridCss(snapshot.tour, SCOPE);
    document.head.appendChild(style);
    cleanups.push(() => style.remove());
    lastScreen ??= snapshot;
    const { screen, cursor, at } = lastScreen;
    for (const view of views) view.draw(allRows(snapshot.tour), screen, cursor, at);
    return snapshot;
  });
  const startPage = (key: PaneKey, frame: MomentFrame) => (): boolean => {
    const snapshot = recorded;
    if (!snapshot || windowsOnStage.omitted(key)) return false;
    frame.start(snapshot.tour);
    const { screen, cursor, at } = lastScreen ?? snapshot;
    frame.draw(allRows(snapshot.tour), screen, cursor, at);
    return true;
  };
  const windows = windowsFor({
    recording: recording.then((snapshot) => snapshot !== null),
    typeface: () => document.fonts.load('4px "Dux Tour Mono"', "a"),
    palette: imageReady(stage.querySelector<HTMLImageElement>("[data-pane=palette] img")!),
    pages: [
      { key: "web", page: web.load(), start: startPage("web", web) },
      { key: "phone", page: phone.load(), start: startPage("phone", phone) },
    ],
  });
  const timers = new Set<ReturnType<typeof setTimeout>>();
  revealWhenReady(windows, {
    waitMs: WINDOW_WAIT_MS,
    later(fn, ms) {
      const timer = setTimeout(() => {
        timers.delete(timer);
        fn();
      }, ms);
      timers.add(timer);
      return () => {
        clearTimeout(timer);
        timers.delete(timer);
      };
    },
    reveal(keys) {
      if (destroyed) return;
      windowsOnStage.show(keys, clock.seconds);
      stage.classList.add("is-live");
      place();
    },
    omit(keys) {
      windowsOnStage.omit(keys);
    },
  });
  cleanups.push(() => timers.forEach(clearTimeout));

  // Playing starts once the recording is here, whichever window is still waiting.
  void recording.then((snapshot) => {
    if (!snapshot) return;
    const view = inView(hero, 0.15);
    cleanups.push(() => view.dispose());
    cleanups.push(
      followConditions(
        player,
        { wide: fromQuery(desktop), reduced: fromQuery(reduced), tab: tabShows(document), view },
        () => {
          if (!clock.running) place();
        },
      ),
    );
  });

  return {
    destroy() {
      destroyed = true;
      void player.setInView(false);
      for (const cleanup of cleanups) cleanup();
    },
  };
}
