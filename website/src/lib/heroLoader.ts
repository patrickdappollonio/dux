/**
 * What the home page runs on every visit to bring the hero's windows in: the only part of
 * them a phone is sent. It loads the windows when the page is as wide as they show at and
 * never otherwise, and a phone is left holding one listener, on the width, so that a
 * resize across it still brings them.
 */
export interface LoaderHost {
  /** The width media query the windows show at. */
  wide: Pick<MediaQueryList, "matches" | "addEventListener" | "removeEventListener">;
  /** Whether the page has finished loading. */
  pageLoaded(): boolean;
  /** Calls `fn` once, when the page has finished loading. */
  onPageLoad(fn: () => void): void;
  /** Fetches and starts the windows. */
  load(): void;
}

export function loadWhenWide(host: LoaderHost): void {
  let started = false;
  let waiting = false;
  const start = () => {
    waiting = false;
    if (started || !host.wide.matches) return;
    started = true;
    host.wide.removeEventListener("change", onWidth);
    host.load();
  };
  // The windows come after the page, so the page's own pictures and code are not held up.
  const onWidth = () => {
    if (host.pageLoaded()) start();
    else if (!waiting) {
      waiting = true;
      host.onPageLoad(start);
    }
  };
  host.wide.addEventListener("change", onWidth);
  // A phone waits for no load event: it has nothing to start until its width changes.
  if (host.wide.matches) onWidth();
}
