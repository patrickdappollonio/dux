// The version the site advertises comes from GitHub's latest release at build time
// (Cargo.toml and package.json hold placeholders); `releases/latest` skips prereleases.
import { DEMO_WEB_UI_ID } from "./demoAnchor";
import { fetchJson, githubHeaders } from "./remote-json";
// @ts-expect-error - plain .mjs helper, shared with the plain-Node build scripts
import { unexpectedShapeWarning } from "./remote-failure.mjs";

/** Looks like a release tag: `v1`, `v1.2`, `v1.2.3`, optional `-rc.1` suffix. */
const TAG_SHAPE = /^v\d+(\.\d+){0,2}(-[0-9A-Za-z.-]+)?$/;

/**
 * The latest published release tag for `repo` (e.g. `"v0.7.0"`), or `null` when
 * the lookup fails or the tag is not version-shaped.
 */
export async function getLatestVersion(repo: string): Promise<string | null> {
  const url = `https://api.github.com/repos/${repo}/releases/latest`;
  const label = `the latest release tag for ${repo}`;
  const effect = "The hero pill renders without a version";
  const data = await fetchJson<{ tag_name?: string }>(url, {
    label,
    effect,
    headers: githubHeaders(),
  });
  if (!data) return null;
  const tag = data.tag_name?.trim();
  if (!tag || !TAG_SHAPE.test(tag)) {
    console.warn(
      unexpectedShapeWarning({
        label,
        url,
        effect,
        detail: tag
          ? `the tag \`${tag}\` is not version-shaped, so it is not rendered as one`
          : "the release carried no `tag_name`",
      }),
    );
    return null;
  }
  return tag;
}

/**
 * The "what's new in this release" stamp on the hero headline; `null` retires the
 * badge from every place it renders.
 */
export const WHATS_NEW_BADGE: string | null = "now with a web UI";

/** Where the badge sends you: the home page's demo window, opened on the web UI. */
export const WHATS_NEW_HREF = `#${DEMO_WEB_UI_ID}`;
