// Known blog authors and their personal links; a listed author's byline is auto-linked,
// an unlisted one renders as plain text, so a one-off guest writer still works.

export interface Author {
  name: string;
  /** Personal site. Absent for authors with no link. */
  url?: string;
}

const AUTHOR_LINKS: Record<string, string> = {
  "Patrick D'appollonio": "https://www.patrickdap.com",
};

// Resolve an author name to a name + optional link.
export function getAuthor(name: string): Author {
  const url = AUTHOR_LINKS[name];
  return url ? { name, url } : { name };
}
