/**
 * The home page's tour player: when the recording plays, pauses and starts over,
 * with the browser's pieces (fetch, animation frames, the clock, the page) handed
 * in by `Tour.astro`, so the same logic runs under a test with none of them.
 */
import { applyFrame, frameTimes, screenAt, tourProblem, type Cursor, type Runs, type Tour } from "./tour";

export interface TourHost {
  /**
   * The recording's text parsed as JSON; rejects when it cannot be fetched, and when
   * `signal` aborts, which is not a failure to report.
   */
  fetchTour(signal: AbortSignal): Promise<unknown>;
  requestFrame(callback: (now: number) => void): number;
  cancelFrame(id: number): void;
  /** The clock `requestFrame`'s callbacks are given, in milliseconds. */
  now(): number;
  /**
   * Redraw `rows` from `screen`; `cursor` is where the cursor shows, if anywhere, and
   * `at` is how far into the recording the screen is, in milliseconds.
   */
  draw(rows: Iterable<number>, screen: Runs[], cursor: Cursor | null, at: number): void;
  /** The tour started or stopped playing; the control shows it. */
  playingChanged(playing: boolean): void;
  /** The recording cannot be played; the control goes and the still stays. */
  unavailable(reason: string): void;
  /** Where the recording first plays from: its poster frame, the default, or its first frame. */
  startAt?: "poster" | "beginning";
}

/** The screen as it stands, for a host that draws it whole. */
export interface TourSnapshot {
  tour: Tour;
  screen: Runs[];
  cursor: Cursor | null;
  at: number;
}

export interface TourPlayer {
  readonly playing: boolean;
  /** The control was pressed: pause when playing, play when not. */
  press(): Promise<void>;
  setInView(inView: boolean): Promise<void>;
  /** Whether the recording is the surface on show rather than the web UI beside it. */
  setShown(shown: boolean): Promise<void>;
  setTabVisible(visible: boolean): Promise<void>;
  setReducedMotion(reduced: boolean): Promise<void>;
  /**
   * Fetches the recording without playing it and resolves with the screen it would play
   * from, or null when it cannot be played; a still drawn from it stays true to the tour.
   */
  prepare(): Promise<TourSnapshot | null>;
}

export function createTourPlayer(host: TourHost): TourPlayer {
  let loading: Promise<Tour | null> | null = null;
  let download: AbortController | null = null;
  let tour: Tour | null = null;
  let times: number[] = [];
  let screen: Runs[] = [];
  let cursor: Cursor | null = null;
  let index = 0;
  let position = 0;
  let startedAt = 0;
  let frameRequest = 0;
  let playing = false;
  let inView = false;
  let shown = true;
  let tabVisible = true;
  let reducedMotion = false;
  let running = false;
  let choice: "play" | "pause" | null = null;

  const load = () => {
    if (loading) return loading;
    const mine = new AbortController();
    download = mine;
    loading = host
      .fetchTour(mine.signal)
      .then((data) => {
        const problem = tourProblem(data as Tour);
        if (problem) throw new Error(`the recording cannot be played: ${problem}`);
        tour = data as Tour;
        times = frameTimes(tour);
        index = host.startAt === "beginning" ? 0 : tour.poster;
        screen = screenAt(tour, index);
        cursor = tour.frames[index][2];
        position = times[index];
        return tour;
      })
      .catch((error) => {
        // A download stopped on purpose leaves nothing to report, and the next play fetches again.
        if (mine.signal.aborted) {
          loading = null;
          return null;
        }
        host.unavailable(error instanceof Error ? error.message : String(error));
        return null;
      });
    return loading;
  };

  const tick = (now: number) => {
    if (!tour || !running) return;
    const changed = new Set<number>();
    if (position + (now - startedAt) >= tour.duration + tour.endHold) {
      index = 0;
      screen = Array.from({ length: tour.rows }, () => []);
      applyFrame(screen, tour.frames[0]);
      cursor = tour.frames[0][2];
      for (let row = 0; row < tour.rows; row++) changed.add(row);
      position = 0;
      startedAt = now;
    }
    const at = position + (now - startedAt);
    while (index + 1 < tour.frames.length && times[index + 1] <= at) {
      index += 1;
      for (const row of applyFrame(screen, tour.frames[index])) changed.add(row);
      const next = tour.frames[index][2];
      if (String(next) !== String(cursor)) {
        if (cursor) changed.add(cursor[1]);
        if (next) changed.add(next[1]);
        cursor = next;
      }
    }
    host.draw(changed, screen, cursor, at);
    frameRequest = host.requestFrame(tick);
  };

  // Each start and each stop takes a new number, so a start that was waiting for the
  // recording goes no further once anything has been pressed or scrolled since.
  let attempt = 0;

  const begin = () => {
    host.cancelFrame(frameRequest);
    running = true;
    startedAt = host.now();
    frameRequest = host.requestFrame(tick);
  };

  const play = async () => {
    if (playing) return;
    playing = true;
    const mine = ++attempt;
    host.playingChanged(true);
    const data = await load();
    if (mine !== attempt) return;
    if (!data) {
      playing = false;
      host.playingChanged(false);
      return;
    }
    begin();
  };

  const pause = () => {
    if (!playing) return;
    playing = false;
    attempt++;
    host.cancelFrame(frameRequest);
    if (running) position += host.now() - startedAt;
    running = false;
    host.playingChanged(false);
  };

  // What the person pressed last decides over what the page does by itself: a press of
  // pause holds the tour until a press of play, and a press of play plays it under
  // reduced motion too, while it is shown, in view and the tab shows.
  const follow = async () => {
    const wanted =
      tabVisible && inView && shown && choice !== "pause" && (choice === "play" || !reducedMotion);
    if (wanted) await play();
    else pause();
  };

  return {
    get playing() {
      return playing;
    },
    async press() {
      if (playing) {
        choice = "pause";
        pause();
      } else {
        choice = "play";
        await play();
      }
    },
    setInView(value) {
      inView = value;
      return follow();
    },
    setShown(value) {
      shown = value;
      // Nothing shows the recording, so a download still under way has no use.
      if (!shown && !tour) download?.abort();
      return follow();
    },
    setTabVisible(value) {
      tabVisible = value;
      return follow();
    },
    setReducedMotion(value) {
      reducedMotion = value;
      return follow();
    },
    async prepare() {
      const data = await load();
      return data ? { tour: data, screen, cursor, at: running ? position + (host.now() - startedAt) : position } : null;
    },
  };
}
