// Pure transforms for the homepage contributor list; all network and filesystem
// work lives in scripts/fetch-contributors.mjs.

// Served path for a contributor's avatar, which the fetch script writes to
// `public/contributors/<login>.png`.
export function avatarPath(login) {
  return `/contributors/${login}.png`;
}

// GitHub's username grammar (1–39 chars, alphanumerics and single hyphens, no
// leading hyphen); a matching login is safe as a filename and URL path segment.
const LOGIN_RE = /^[A-Za-z0-9](?:[A-Za-z0-9-]{0,38})$/;

// True when `value` is an https URL on exactly `host`; pins avatar and profile
// URLs to GitHub so a tampered API response cannot redirect them (no SSRF, no javascript:).
function isHttpsHost(value, host) {
  try {
    const u = new URL(value);
    return u.protocol === "https:" && u.hostname === host;
  } catch {
    return false;
  }
}

// Transform the raw GitHub contributors response: bots and malformed records are dropped,
// contribution order is preserved, and every field a consumer trusts is validated here.
export function normalizeContributors(records) {
  if (!Array.isArray(records)) return [];
  return records
    .filter(
      (r) =>
        r &&
        typeof r.login === "string" &&
        LOGIN_RE.test(r.login) &&
        typeof r.html_url === "string" &&
        r.html_url.startsWith("https://github.com/") &&
        typeof r.avatar_url === "string" &&
        isHttpsHost(r.avatar_url, "avatars.githubusercontent.com") &&
        r.type !== "Bot" &&
        !r.login.endsWith("[bot]"),
    )
    .map((r) => ({
      login: r.login,
      profileUrl: r.html_url,
      avatarUrl: r.avatar_url,
      avatar: avatarPath(r.login),
    }));
}

// Reduces the working list to the fields persisted in contributors.json; the remote
// `avatarUrl` is dropped because the site serves the downloaded local copy.
export function toSnapshot(normalized) {
  return normalized.map(({ login, profileUrl, avatar }) => ({
    login,
    profileUrl,
    avatar,
  }));
}
