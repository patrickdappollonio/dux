/**
 * When each of the hero's windows appears: when its own content is ready, never later than
 * its neighbours' content makes it, and not at all when its content has not arrived within
 * the wait. Pure, so the rule is tested without a browser.
 */
import type { PaneKey } from "./heroLayout";

/** How long a window's content may take before the window is left out, in milliseconds. */
export const WINDOW_WAIT_MS = 10_000;

export interface HeroWindow {
  /** The panes that show this content. */
  keys: PaneKey[];
  /** Resolves true when the content is ready, false when it cannot be; a rejection counts as false. */
  ready: Promise<boolean>;
}

export interface RevealHost {
  waitMs: number;
  /** Calls `fn` after `ms`; returns the way to cancel. */
  later(fn: () => void, ms: number): () => void;
  reveal(keys: PaneKey[]): void;
  omit(keys: PaneKey[]): void;
}

/**
 * Starts the wait of each window at once and settles each on its own: revealed when its
 * content is ready, left out when it fails or does not arrive in time, and final either
 * way, so a window left out stays out whatever arrives later.
 */
export function revealWhenReady(windows: HeroWindow[], host: RevealHost): void {
  for (const { keys, ready } of windows) {
    let settled = false;
    let cancel = () => {};
    const settle = (ok: boolean) => {
      if (settled) return;
      settled = true;
      cancel();
      if (ok) host.reveal(keys);
      else host.omit(keys);
    };
    cancel = host.later(() => settle(false), host.waitMs);
    ready.then(settle, () => settle(false));
  }
}

export interface WindowContent {
  /** Resolves true when the recording is here and can be drawn from, false when it cannot be. */
  recording: Promise<boolean>;
  /** Loads the typeface the recording is drawn in; a failure to load it does not keep the windows out. */
  typeface(): Promise<unknown>;
  /** Resolves true when the command palette's picture is shown. */
  palette: Promise<boolean>;
  /** The windows that are pages: each needs its page and the recording, and `start` puts the recording into it. */
  pages: Array<{ key: PaneKey; page: Promise<boolean>; start(): boolean }>;
}

/**
 * What each window waits for and nothing more: the recording's windows for the recording and
 * its typeface, each page for itself and the recording, the palette for its picture. None
 * waits for another's page or picture, so the recording never waits on a slow window.
 */
export function windowsFor(content: WindowContent): HeroWindow[] {
  return [
    { keys: ["palette"], ready: content.palette },
    {
      keys: ["tui", "roster", "changes", "conversation", "agents"],
      ready: content.recording.then(async (here) => {
        if (!here) return false;
        await content.typeface().catch(() => null);
        return true;
      }),
    },
    ...content.pages.map(({ key, page, start }) => ({
      keys: [key],
      ready: Promise.all([content.recording, page]).then(([here, loaded]) => here && loaded && start()),
    })),
  ];
}
