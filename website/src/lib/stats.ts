// Build-time project stats for the homepage, fetched once and baked into the HTML;
// each returns `null` on failure so the caller hides that counter.
import { fetchJson, githubHeaders } from "./remote-json";
// @ts-expect-error - plain .mjs helper, shared with the plain-Node build scripts
import { unexpectedShapeWarning } from "./remote-failure.mjs";

interface Release {
  assets?: Array<{ download_count?: number }>;
}

export async function getReleaseDownloads(repo: string): Promise<number | null> {
  const releases = await fetchJson<Release[]>(
    `https://api.github.com/repos/${repo}/releases?per_page=100`,
    {
      label: `the release download total for ${repo}`,
      effect: "The Downloads counter (and the combined Total) is hidden",
      headers: githubHeaders(),
    },
  );
  if (!releases) return null;
  let total = 0;
  for (const release of releases) {
    for (const asset of release.assets ?? []) {
      total += asset.download_count ?? 0;
    }
  }
  return total;
}

// Earliest day npm exposes download statistics for any package.
const NPM_STATS_EPOCH = "2015-01-10";

function isoDay(d: Date): string {
  return d.toISOString().slice(0, 10);
}

// First-publish day for a package, the lower bound when summing all-time downloads;
// falls back to the npm stats epoch, which reaches the same total.
async function getNpmFirstPublish(pkg: string): Promise<string> {
  const data = await fetchJson<{ time?: { created?: string } }>(
    `https://registry.npmjs.org/${pkg}`,
    {
      label: `the first-publish date for ${pkg}`,
      effect:
        "The all-time window falls back to npm's stats epoch, which moves no figure on the page",
    },
  );
  const created = data?.time?.created?.slice(0, 10);
  return created && created > NPM_STATS_EPOCH ? created : NPM_STATS_EPOCH;
}

// Sums lifetime npm downloads in consecutive non-overlapping windows, because npm's
// point API caps each query at 18 months; `null` when no window yields data.
export async function getNpmTotal(pkg: string): Promise<number | null> {
  const label = `all-time npm downloads for ${pkg}`;
  const effect = "The npm counter (and the combined Total) is hidden";
  const today = new Date();
  let windowStart = new Date(await getNpmFirstPublish(pkg));
  let total = 0;
  let windows = 0;
  let missed = 0;
  while (windowStart <= today) {
    const windowEnd = new Date(windowStart);
    windowEnd.setMonth(windowEnd.getMonth() + 17);
    if (windowEnd > today) windowEnd.setTime(today.getTime());
    const url = `https://api.npmjs.org/downloads/point/${isoDay(windowStart)}:${isoDay(windowEnd)}/${pkg}`;
    const data = await fetchJson<{ downloads?: number }>(url, { label, effect });
    windows++;
    if (typeof data?.downloads === "number") {
      total += data.downloads;
    } else {
      missed++;
      if (data) {
        console.warn(
          unexpectedShapeWarning({
            label,
            url,
            effect: "That window contributes nothing to the total",
            detail: "the response carried no numeric `downloads`",
          }),
        );
      }
    }
    windowStart = new Date(windowEnd);
    windowStart.setDate(windowStart.getDate() + 1);
  }
  if (missed === windows) return null;
  if (missed > 0) {
    console.warn(
      `site build: the npm counter for ${pkg} is an UNDERCOUNT. ${missed} of ${windows} ` +
        "17-month windows did not return data, so the figure shown covers only the rest " +
        "of the package's lifetime. Rebuild once npm answers to get the real total.",
    );
  }
  return total;
}

/** A count as the page shows it and as a screen reader says it. */
export interface Count {
  shown: string;
  spoken: string;
}

/** From here up a count is shortened; below it every digit shows. */
export const SHORTEN_FROM = 50_000;

const exact = new Intl.NumberFormat("en-US");

/** `tenths` of a unit, its decimal left out when it is a zero: 500 reads "50", 523 reads "52.3". */
const withDecimal = (tenths: number) => (tenths % 10 === 0 ? String(tenths / 10) : (tenths / 10).toFixed(1));

/**
 * The one style of every download and install count on the site: exact with a thousands
 * separator below `SHORTEN_FROM`, else in thousands or millions with one decimal, which a
 * round number leaves out ("50k", not "50.0k"). `spoken` is always the exact number.
 */
export function formatCount(n: number): Count {
  const spoken = exact.format(n);
  if (n < SHORTEN_FROM) return { shown: spoken, spoken };
  const thousandTenths = Math.round(n / 100);
  if (thousandTenths < 10_000) return { shown: `${withDecimal(thousandTenths)}k`, spoken };
  return { shown: `${withDecimal(Math.round(n / 100_000))}M`, spoken };
}

/**
 * Every install counted, GitHub and Homebrew with npm; null unless both counts arrived
 * and found some, so the page never shows an undercount or a zero.
 */
export function installTotal(downloads: number | null, npm: number | null): Count | null {
  if (downloads === null || npm === null) return null;
  const total = downloads + npm;
  return total > 0 ? formatCount(total) : null;
}
