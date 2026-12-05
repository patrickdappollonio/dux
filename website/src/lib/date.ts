// Shared date formatting for the blog (index list, post header, RSS dates); one helper
// means the listing, the post page and the feed never drift in how a date reads.

// Long, human date, e.g. "June 8, 2026". A bare `2026-06-08` frontmatter date is parsed as
// UTC midnight, so formatting in UTC keeps the displayed day stable on any build machine.
export function formatDate(date: Date): string {
  return date.toLocaleDateString("en-US", {
    year: "numeric",
    month: "long",
    day: "numeric",
    timeZone: "UTC",
  });
}

// Machine-readable `YYYY-MM-DD` for the <time datetime> attribute, also in UTC
// for the same stability reason.
export function isoDate(date: Date): string {
  return date.toISOString().slice(0, 10);
}
