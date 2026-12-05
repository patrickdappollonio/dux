// Presentation decisions about a fetched diff payload, kept pure so they are
// testable without mounting Monaco, which cannot run under vitest.

// Monaco models always have >=1 line, creating a phantom insertion on an empty
// modified side; content-based so files truncated to zero bytes match too.
export function isAllDeleteDiff(diff: {
  original: string
  modified: string
  binary: boolean
}): boolean {
  return !diff.binary && diff.original !== "" && diff.modified === ""
}

// Disables the canvas overview ruler (unreachable by CSS) and line highlight
// on all-delete diffs so Monaco's phantom empty line leaves no artifacts.
export function allDeleteDiffOptions(allDelete: boolean): {
  renderOverviewRuler: boolean
  renderLineHighlight: "line" | "none"
} {
  return allDelete
    ? { renderOverviewRuler: false, renderLineHighlight: "none" }
    : { renderOverviewRuler: true, renderLineHighlight: "line" }
}
