// One place that turns a failed build-time lookup into a line a human can act on, shared
// by `src/lib/remote-json.ts` and `scripts/fetch-contributors.mjs`. Such an input degrades
// rather than failing the build, and the degradation must never be silent: each message
// names the input it skipped, what the server answered, and what to do about it.

// A token lifts the unauthenticated limit from about 60 requests an hour to 5000. CI
// passes the workflow's own `github.token` as GH_TOKEN, so rate limiting shows up
// locally far more often than on a deploy.
const TOKEN_ADVICE =
  "Set GH_TOKEN to lift it (CI already does: see .github/workflows/pages.yml); " +
  "locally, `export GH_TOKEN=$(gh auth token)` is enough, and no token scopes " +
  "are needed for public data.";

/**
 * Emit a degradation line: `console.warn` on a terminal, a `::warning::` workflow command
 * under GitHub Actions, where a green deploy would otherwise hide it. Workflow commands
 * are read from STDOUT, so that path uses `console.log`, and newlines are percent-encoded
 * to keep the command on one line.
 */
export function emitDegradation(message) {
  if (process.env.GITHUB_ACTIONS === "true") {
    console.log(`::warning::${String(message).replace(/\r/g, "").replace(/\n/g, "%0A")}`)
    return
  }
  console.warn(message)
}

/** True for a URL served by the GitHub REST API, whose 403 means rate limit. */
export function isGitHubApi(url) {
  try {
    return new URL(url).hostname === "api.github.com";
  } catch {
    return false;
  }
}

// A GitHub 403 or 429 is the rate limiter, not a permissions problem: the
// repositories this site reads are public and need no permission at all.
function isRateLimited(url, status) {
  return isGitHubApi(url) && (status === 403 || status === 429);
}

function statusLine(status, statusText) {
  const text = statusText ? ` ${statusText}` : "";
  return `HTTP ${status}${text}`;
}

/**
 * A readable reason from a thrown fetch error: Node's fetch reports every transport
 * problem as the bare string "fetch failed" and hides the useful part on `cause`, so
 * this unwraps one level. `timeoutText` is what to say when the abort timer fired.
 */
export function errorReason(e, timeoutText = "timed out") {
  if (e?.name === "AbortError") return timeoutText;
  const message = e?.message ?? String(e);
  const cause = e?.cause?.message;
  return cause && cause !== message ? `${message}: ${cause}` : message;
}

/**
 * The warning printed when a build-time lookup fails and the site degrades: `label` names
 * the input, `effect` what the site does instead, and `status` or `reason` what happened;
 * `hasToken` picks the rate-limit advice.
 */
export function degradationWarning({
  label,
  url,
  effect,
  status,
  statusText,
  reason,
  hasToken = false,
}) {
  const parts = [`site build: skipping ${label}.`];

  if (typeof status === "number") {
    parts.push(`${statusLine(status, statusText)} from ${url}.`);
    if (isRateLimited(url, status)) {
      parts.push(
        `A ${status} from the GitHub API is RATE LIMITING, not a permissions problem: ` +
          "this data is public and needs no access. Unauthenticated builds share " +
          "about 60 requests an hour per IP.",
      );
      parts.push(
        hasToken
          ? "A token was already in use, so this hit the authenticated limit; wait for the window to reset and build again."
          : TOKEN_ADVICE,
      );
    } else if (status === 404) {
      parts.push(
        "A 404 means the repository, release or package does not exist, is private, " +
          "or has never published anything. That is not rate limiting and a token will " +
          "not change it; check the name in the source.",
      );
    } else if (status >= 500) {
      parts.push(
        "A 5xx is the upstream service failing, not this build; it usually clears on its own.",
      );
    } else {
      parts.push("The server answered, but not with the data this build asked for.");
    }
  } else {
    parts.push(`No response from ${url} (${reason ?? "unknown error"}).`);
    parts.push(
      "Nothing answered at all, so this is connectivity (offline, proxy, firewall, " +
        "or a timeout), not rate limiting and not a missing resource.",
    );
  }

  parts.push(`${effect} and the build continues.`);
  return parts.join(" ");
}

/**
 * The warning for a lookup that succeeded without carrying the value the site needs: the
 * endpoint answered, the shape did not match, so there is nothing to retry and no token to set.
 */
export function unexpectedShapeWarning({ label, url, effect, detail }) {
  return (
    `site build: skipping ${label}. ${url} answered successfully but ${detail}. ` +
    "That is a response-shape problem rather than a network or rate-limit one, so " +
    `retrying will not help. ${effect} and the build continues.`
  );
}
