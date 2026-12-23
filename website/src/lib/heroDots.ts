/**
 * The dots behind the hero's windows: a still grid, drawn by CSS, that lights up in rings
 * spreading from where the pointer passes or presses. This module draws the rings on a 2D
 * canvas, only while one is alive, the hero is in view and the tab is visible.
 */

/** The grid's pitch, in CSS pixels; the dots sit at the middle of each cell. */
export const CELL = 44;

export const RIPPLE = {
  /** Rings alive at once; the next one takes the oldest one's place. */
  slots: 8,
  /** The least time between two rings left by a moving pointer. */
  throttleMs: 120,
  speedPxPerSec: 210,
  /** The width of a ring's soft front. */
  bandPx: 34,
  lifeSec: 3,
  glideAmp: 0.7,
  pressAmp: 1.6,
  /** The most light a dot takes from rings that overlap there. */
  maxGlow: 1.4,
};

/** Below this a lit dot does not differ from a still one. */
export const VISIBLE_GLOW = 0.03;

interface Ring {
  x: number;
  y: number;
  bornSec: number;
  amp: number;
}

/** How far out from its origin a ring can still light a dot, `ageSec` after it started. */
export function ringReach(ageSec: number): number {
  return ageSec * RIPPLE.speedPxPerSec + RIPPLE.bandPx * 3;
}

/** The rings alive at once, oldest replaced first, in CSS pixels from the hero's top left. */
export class Ripples {
  private readonly rings: Ring[] = [];
  private next = 0;
  private lastGlideMs = -Infinity;

  /** A press, which always leaves a ring. */
  press(x: number, y: number, nowSec: number): void {
    this.add({ x, y, bornSec: nowSec, amp: RIPPLE.pressAmp });
  }

  /** A pointer passing; returns false when it came too soon after the last ring it left. */
  glide(x: number, y: number, nowMs: number): boolean {
    if (nowMs - this.lastGlideMs < RIPPLE.throttleMs) return false;
    this.lastGlideMs = nowMs;
    this.add({ x, y, bornSec: nowMs / 1000, amp: RIPPLE.glideAmp });
    return true;
  }

  clear(): void {
    this.rings.length = 0;
    this.next = 0;
  }

  /** The rings still spreading at `nowSec`. */
  alive(nowSec: number): Ring[] {
    return this.rings.filter((ring) => {
      const age = nowSec - ring.bornSec;
      return age >= 0 && age < RIPPLE.lifeSec;
    });
  }

  private add(ring: Ring): void {
    if (this.rings.length < RIPPLE.slots) this.rings.push(ring);
    else this.rings[this.next] = ring;
    this.next = (this.next + 1) % RIPPLE.slots;
  }
}

/**
 * The light the rings give a dot at (x, y): each ring's soft front passing over it, fading
 * as the ring ages and as it spreads over a longer circle.
 */
export function glowAt(rings: readonly Ring[], x: number, y: number, nowSec: number): number {
  let glow = 0;
  for (const ring of rings) {
    const age = nowSec - ring.bornSec;
    if (age < 0 || age >= RIPPLE.lifeSec) continue;
    const front = age * RIPPLE.speedPxPerSec;
    const band = (Math.hypot(x - ring.x, y - ring.y) - front) / RIPPLE.bandPx;
    glow += (ring.amp * (1 - age / RIPPLE.lifeSec) * Math.exp(-band * band)) / (1 + front / 1100);
  }
  return Math.min(glow, RIPPLE.maxGlow);
}

/** Whether a pointer moving with no button down leaves rings: a mouse, with motion allowed. */
export function leavesTrail(pointerType: string, reducedMotion: boolean, hovers: boolean): boolean {
  return !reducedMotion && hovers && pointerType === "mouse";
}

const ACCENT = [0, 212, 255] as const;

function smoothstep(edge0: number, edge1: number, x: number): number {
  const t = Math.min(1, Math.max(0, (x - edge0) / (edge1 - edge0)));
  return t * t * (3 - 2 * t);
}

/**
 * The light a lit dot adds at `r` CSS pixels from its centre, as sRGB bytes: a core that
 * grows with the glow, a small halo around it, and white at the crest of a ring.
 */
export function dotLight(glow: number, r: number): [number, number, number] {
  const lit = Math.min(glow, 1);
  const white = smoothstep(0.55, 1.15, glow) * 0.65;
  const coreR = 1.2 + lit * 1.9;
  const core = 1 - smoothstep(coreR - 0.75, coreR + 0.75, r);
  const halo = 1 - smoothstep(0, 4.5 + lit * 4, r);
  const k = core * lit * 1.1 + halo * halo * lit * 0.2;
  return ACCENT.map((c) => Math.min(255, (c + (255 - c) * white) * k)) as [number, number, number];
}

/** How many glow levels the dot pictures are drawn at, from none to `RIPPLE.maxGlow`. */
const LEVELS = 48;
/** A dot picture's side, in CSS pixels: room for the widest halo. */
const SPRITE = 20;

/** Every dot picture at `dpr`, side by side in one canvas, each centred in its square. */
function drawSprites(dpr: number): { sheet: HTMLCanvasElement; side: number } {
  const side = Math.ceil(SPRITE * dpr / 2) * 2;
  const sheet = document.createElement("canvas");
  sheet.width = side * LEVELS;
  sheet.height = side;
  const ctx = sheet.getContext("2d")!;
  const image = ctx.createImageData(sheet.width, side);
  for (let level = 0; level < LEVELS; level++) {
    const glow = ((level + 1) / LEVELS) * RIPPLE.maxGlow;
    for (let py = 0; py < side; py++) {
      for (let px = 0; px < side; px++) {
        const r = Math.hypot(px + 0.5 - side / 2, py + 0.5 - side / 2) / dpr;
        const light = dotLight(glow, r);
        // Light added over the near-black page: the brightest channel is the cover, and
        // the colour is the light over it, so the dot reads the same as added light.
        const alpha = Math.max(...light);
        const at = (py * sheet.width + level * side + px) * 4;
        if (alpha <= 0) continue;
        image.data[at] = (light[0] / alpha) * 255;
        image.data[at + 1] = (light[1] / alpha) * 255;
        image.data[at + 2] = (light[2] / alpha) * 255;
        image.data[at + 3] = alpha;
      }
    }
  }
  ctx.putImageData(image, 0, 0);
  return { sheet, side };
}

export interface HeroDots {
  destroy(): void;
}

/**
 * Puts the rings' canvas into the hero's `[data-hero-dots]` layer and follows the pointer,
 * for as long as motion is allowed. Under reduced motion nothing is made: the still dots
 * are CSS, and the one thing kept is the listener that notices motion being allowed again.
 */
export function mountHeroDots(hero: HTMLElement, desktop: MediaQueryList): HeroDots | null {
  const layer = hero.querySelector<HTMLElement>("[data-hero-dots]");
  if (!layer) return null;
  const reduced = matchMedia("(prefers-reduced-motion: reduce)");
  let live: HeroDots | null = null;
  const follow = () => {
    if (reduced.matches) {
      live?.destroy();
      live = null;
    } else {
      live ??= lightRings(hero, layer, desktop, reduced);
    }
  };
  reduced.addEventListener("change", follow);
  follow();
  return {
    destroy() {
      reduced.removeEventListener("change", follow);
      live?.destroy();
      live = null;
    },
  };
}

/** The canvas, the pointer listeners and the observers that draw the rings; made only while motion is allowed. */
function lightRings(hero: HTMLElement, layer: HTMLElement, desktop: MediaQueryList, reduced: MediaQueryList): HeroDots | null {
  const canvas = document.createElement("canvas");
  const ctx = canvas.getContext("2d");
  if (!ctx) return null;
  layer.appendChild(canvas);

  const hovers = matchMedia("(hover: hover)");
  const ripples = new Ripples();
  const cleanups: Array<() => void> = [() => canvas.remove()];
  const listen = (target: EventTarget, type: string, fn: EventListener, options?: AddEventListenerOptions) => {
    target.addEventListener(type, fn, options);
    cleanups.push(() => target.removeEventListener(type, fn, options));
  };

  let raf = 0;
  let inView = true;
  const drawing = () => inView && !document.hidden && desktop.matches && !reduced.matches;

  let dpr = 0;
  let sprites: ReturnType<typeof drawSprites> | null = null;
  let width = 0;
  let height = 0;
  const size = () => {
    width = layer.clientWidth;
    height = layer.clientHeight;
    const ratio = Math.min(window.devicePixelRatio || 1, 3);
    if (ratio !== dpr) {
      dpr = ratio;
      sprites = drawSprites(dpr);
    }
    canvas.width = Math.round(width * dpr);
    canvas.height = Math.round(height * dpr);
  };
  const resize = new ResizeObserver(() => {
    size();
    if (raf === 0) paint(performance.now() / 1000);
  });
  resize.observe(layer);
  cleanups.push(() => resize.disconnect());

  /** Draws the rings at `nowSec`; returns whether any is still alive. */
  const paint = (nowSec: number): boolean => {
    ctx.clearRect(0, 0, canvas.width, canvas.height);
    const rings = ripples.alive(nowSec);
    if (rings.length === 0 || !sprites) return false;
    let x0 = Infinity;
    let y0 = Infinity;
    let x1 = -Infinity;
    let y1 = -Infinity;
    for (const ring of rings) {
      const reach = ringReach(nowSec - ring.bornSec);
      x0 = Math.min(x0, ring.x - reach);
      y0 = Math.min(y0, ring.y - reach);
      x1 = Math.max(x1, ring.x + reach);
      y1 = Math.max(y1, ring.y + reach);
    }
    const { sheet, side } = sprites;
    const first = (from: number) => Math.max(0, Math.ceil((from - CELL / 2) / CELL));
    const last = (to: number, size: number) => Math.min(Math.floor((size - CELL / 2) / CELL), Math.floor((to - CELL / 2) / CELL));
    for (let row = first(y0); row <= last(y1, height); row++) {
      const y = row * CELL + CELL / 2;
      for (let col = first(x0); col <= last(x1, width); col++) {
        const x = col * CELL + CELL / 2;
        const glow = glowAt(rings, x, y, nowSec);
        if (glow < VISIBLE_GLOW) continue;
        const level = Math.min(LEVELS - 1, Math.round((glow / RIPPLE.maxGlow) * LEVELS) - 1);
        if (level < 0) continue;
        ctx.drawImage(sheet, level * side, 0, side, side, Math.round(x * dpr) - side / 2, Math.round(y * dpr) - side / 2, side, side);
      }
    }
    return true;
  };

  const frame = (nowMs: number) => {
    raf = 0;
    if (!drawing()) return;
    if (paint(nowMs / 1000)) raf = requestAnimationFrame(frame);
  };
  const wake = () => {
    if (raf === 0 && drawing()) raf = requestAnimationFrame(frame);
  };
  const follow = () => {
    if (!desktop.matches) {
      ripples.clear();
      ctx.clearRect(0, 0, canvas.width, canvas.height);
    }
    wake();
  };

  const at = (event: PointerEvent) => {
    const box = layer.getBoundingClientRect();
    const x = event.clientX - box.left;
    const y = event.clientY - box.top;
    return x >= 0 && y >= 0 && x <= box.width && y <= box.height ? { x, y } : null;
  };
  listen(hero, "pointermove", ((event: PointerEvent) => {
    if (!drawing() || !leavesTrail(event.pointerType, reduced.matches, hovers.matches)) return;
    const point = at(event);
    if (point && ripples.glide(point.x, point.y, performance.now())) wake();
  }) as EventListener, { passive: true });
  listen(hero, "pointerdown", ((event: PointerEvent) => {
    if (!drawing()) return;
    const point = at(event);
    if (!point) return;
    ripples.press(point.x, point.y, performance.now() / 1000);
    wake();
  }) as EventListener, { passive: true });
  listen(document, "visibilitychange", wake);
  listen(desktop, "change", follow);

  const seen = new IntersectionObserver(([entry]) => {
    inView = entry.isIntersecting;
    wake();
  });
  seen.observe(hero);
  cleanups.push(() => seen.disconnect());

  size();
  return {
    destroy() {
      cancelAnimationFrame(raf);
      for (const cleanup of cleanups) cleanup();
    },
  };
}
