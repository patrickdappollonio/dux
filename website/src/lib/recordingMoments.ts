/**
 * Where the terminal UI recording shows what the web UI beside it shows. The hero's web UI
 * and phone change at moments of the recording (an agent finishes its edits, another one
 * needs the person, the selection moves); none of those times is written down here or
 * anywhere else: each moment is stated as what the recording's screen shows then, and the
 * time is the first frame that shows it. A recording that no longer shows a moment fails the
 * build with a sentence naming it, and a recording with other timing moves the windows with it.
 */
import { applyFrame, frameTimes, rowText, type Cut, type Runs, type Tour } from "./tour";

/** The agent's output, inside the recording's centre pane, as the web UI shows it. */
export const OUTPUT_CUT: Cut = { c0: 30, c1: 110, r0: 2, r1: 31 };

/** The part of the agent's output a phone's width holds. */
export const PHONE_OUTPUT_CUT: Cut = { c0: 30, c1: 77, r0: 2, r1: 31 };

/** The agent states the recording's list prints. */
export type AgentState = "Working" | "Needs you" | "Typing" | "Idle";

export interface ExpectedFile {
  status: string;
  path: string;
  additions: number;
  deletions: number;
  /** A folder row's file count, which the recording prints in place of the line counts. */
  files?: number;
}

/** What the recording's screen must show for a moment of the web UI. */
export interface Expectation {
  /** The agent the person has selected. */
  focused: string;
  /** Every agent in the list, with its project and state. */
  roster: Array<{ agent: string; project: string; state: AgentState }>;
  /** The selected agent's changed files. */
  files: ExpectedFile[];
}

/** The screen's columns `c0..c1-1` of row `row`, padded with blanks. */
function cells(screen: Runs[], row: number, c0: number, c1: number): string {
  const text = Array.from(rowText(screen[row] ?? []));
  return Array.from({ length: c1 - c0 }, (_, i) => text[c0 + i] ?? " ").join("");
}

/** The recording's panes: the agents list, the centre pane and the changes list. */
const LIST = { c0: 0, c1: 29 };
const CENTRE = { c0: 29, c1: 111 };
const CHANGES = { c0: 111, c1: 144 };

interface Reading {
  project: string | null;
  focused: string | null;
  roster: Array<{ agent: string; project: string; state: string }>;
  changesCount: number | null;
  files: ExpectedFile[];
  centreTitle: string;
}

/** What the screen shows of the workspace. */
export function read(screen: Runs[], rows: number): Reading {
  const header = /project: (\S+) .*agent: (\S+)/.exec(cells(screen, 0, 0, 144));
  const roster: Reading["roster"] = [];
  for (let row = 2; row < rows; row++) {
    const state = /※\s+(\S+) · (\S+(?: you)?)/.exec(cells(screen, row, LIST.c0, LIST.c1));
    const name = /^│\s*\S\s+(\S+)\s*│?\s*$/.exec(cells(screen, row - 1, LIST.c0, LIST.c1));
    if (state && name) roster.push({ agent: name[1], project: state[1], state: state[2].replace(/\.+$/, "") });
  }
  const files: ExpectedFile[] = [];
  for (let row = 2; row < rows; row++) {
    const line = cells(screen, row, CHANGES.c0, CHANGES.c1);
    const file = /^│\s*(\S)\s+(?:▸\s+)?(\S+?)\/?\s+(?:(\d+) files?|\+(\d+)(?:\s+-(\d+))?|-(\d+))\s*│?\s*$/.exec(line);
    if (!file) continue;
    files.push({
      status: file[1],
      path: file[2],
      additions: Number(file[4] ?? 0),
      deletions: Number(file[5] ?? file[6] ?? 0),
      ...(file[3] ? { files: Number(file[3]) } : {}),
    });
  }
  const count = /Changes \((\d+)\)/.exec(cells(screen, 1, CHANGES.c0, CHANGES.c1));
  return {
    project: header?.[1] ?? null,
    focused: header?.[2] ?? null,
    roster,
    changesCount: count ? Number(count[1]) : null,
    files,
    centreTitle: cells(screen, 1, CENTRE.c0, CENTRE.c1),
  };
}

/** How the screen differs from `expected`; empty when it shows exactly that. */
export function differences(reading: Reading, expected: Expectation): string[] {
  const out: string[] = [];
  if (reading.focused !== expected.focused) {
    out.push(`the header names agent ${JSON.stringify(reading.focused)}, not ${JSON.stringify(expected.focused)}`);
  }
  const project = expected.roster.find((entry) => entry.agent === expected.focused)?.project;
  if (project !== undefined && reading.project !== project) {
    out.push(`the header names project ${JSON.stringify(reading.project)}, not ${JSON.stringify(project)}`);
  }
  for (const want of expected.roster) {
    const got = reading.roster.find((entry) => entry.agent === want.agent);
    if (!got) out.push(`the list has no agent ${want.agent}`);
    else if (got.state !== want.state) out.push(`the list shows ${want.agent} as ${JSON.stringify(got.state)}, not ${JSON.stringify(want.state)}`);
    else if (got.project !== want.project) out.push(`the list shows ${want.agent} under ${got.project}, not ${want.project}`);
  }
  if (reading.roster.length !== expected.roster.length) {
    out.push(`the list shows ${reading.roster.length} agents, not ${expected.roster.length}`);
  }
  if (reading.changesCount !== expected.files.length) {
    out.push(`the changes title counts ${reading.changesCount}, not ${expected.files.length}`);
  }
  const printed = (file: ExpectedFile) => JSON.stringify([file.status, file.path, file.additions, file.deletions, file.files ?? null]);
  if (reading.files.map(printed).join() !== expected.files.map(printed).join()) {
    out.push(`the changes list shows [${reading.files.map((file) => file.path).join(", ")}], not [${expected.files.map((file) => file.path).join(", ")}]`);
  }
  return out;
}

/** The sentence that names a moment. */
function describe(index: number, expected: Expectation): string {
  const roster = expected.roster.map((entry) => `${entry.agent} ${entry.state}`).join(", ");
  const files = expected.files.map((file) => file.path).join(", ") || "none";
  return `moment ${index + 1} (${expected.focused} selected; ${roster}; changed files: ${files})`;
}

/**
 * The time each moment starts to hold, in milliseconds into the recording: the first frame,
 * after the previous moment's, whose screen shows exactly what the moment says.
 */
export function momentTimes(tour: Tour, moments: Expectation[]): number[] {
  const times = frameTimes(tour);
  const screen: Runs[] = Array.from({ length: tour.rows }, () => []);
  const found: number[] = [];
  let next = 0;
  let previous = -1;
  let closest: string[] | null = null;
  for (let index = 0; index < tour.frames.length && next < moments.length; index++) {
    applyFrame(screen, tour.frames[index]);
    // Two moments never share a frame: the second would be a moment nobody could tell apart.
    if (index === previous) continue;
    const wrong = differences(read(screen, tour.rows), moments[next]);
    if (wrong.length === 0) {
      found.push(times[index]);
      previous = index;
      next++;
      closest = null;
    } else if (closest === null || wrong.length < closest.length) {
      closest = wrong;
    }
  }
  if (next < moments.length) {
    const after = found.length > 0 ? `after the one before it, at ${found[found.length - 1]} ms` : "";
    throw new Error(
      `the recording never shows ${describe(next, moments[next])} ${after}; the nearest screen differs in that ${closest?.join("; ") ?? "it never shows an agent list"}`,
    );
  }
  return found;
}

/**
 * When the recording's centre pane turns into a diff, from the frame after `from` ms: the web
 * UI and the phone open a diff elsewhere, so their terminals keep the output from before it.
 */
export function diffOpensAt(tour: Tour, from: number): number {
  const times = frameTimes(tour);
  const screen: Runs[] = Array.from({ length: tour.rows }, () => []);
  for (let index = 0; index < tour.frames.length; index++) {
    applyFrame(screen, tour.frames[index]);
    if (times[index] > from && read(screen, tour.rows).centreTitle.startsWith("╭Diff")) return times[index];
  }
  throw new Error(`the recording never opens a diff in its centre pane after ${from} ms`);
}

/**
 * Why `cut` does not hold the centre pane's text, or null when it does: the pane's own left
 * border one column before it, its top border above and the line above its key hints below,
 * and, for the whole pane, its right border at the end.
 */
export function cutProblem(tour: Tour, cut: Cut, whole: boolean, at: number): string | null {
  const times = frameTimes(tour);
  const screen: Runs[] = Array.from({ length: tour.rows }, () => []);
  for (let index = 0; index < tour.frames.length && times[index] <= at; index++) applyFrame(screen, tour.frames[index]);
  const at1 = (row: number, column: number) => cells(screen, row, column, column + 1);
  if (at1(cut.r0 - 1, cut.c0 - 1) !== "╭") return `the pane's top left corner is not at column ${cut.c0 - 1}, row ${cut.r0 - 1}`;
  for (let row = cut.r0; row < cut.r1; row++) {
    if (at1(row, cut.c0 - 1) !== "│") return `the pane's left border is not at column ${cut.c0 - 1} in row ${row}`;
    if (whole && at1(row, cut.c1) !== "│") return `the pane's right border is not at column ${cut.c1} in row ${row}`;
  }
  if (!/^─+$/.test(cells(screen, cut.r1, cut.c0, cut.c1))) return `the line above the key hints is not at row ${cut.r1}`;
  if (whole && at1(cut.r0 - 1, cut.c1) !== "╮") return `the pane's top right corner is not at column ${cut.c1}`;
  return null;
}
