// What the build requires of the figures, shared by `scripts/render-figure.mjs`, which
// refuses to write a collapsed render, and `scripts/verify-figure.mjs`, which checks what
// the build emitted. Plain `.mjs` because both are plain Node scripts.

/** A render smaller than this means the tree collapsed or the seed did not land. */
export const MIN_FIGURE_BYTES = 20_000;

/**
 * Why a figure's moments (`moments.json`, `phone-moments.json`: the first page whole and
 * each moment's edits to it) would draw a collapsed page, as sentences; empty when they
 * would not. Every moment's page is measured, not only the first, and each must hold `needles`.
 */
export function momentsProblems(moments, label, needles = []) {
  const problems = [];
  if (!moments || typeof moments.base !== "string" || !Array.isArray(moments.moments) || moments.moments.length === 0) {
    return [`${label} is not a page with moments.`];
  }
  for (const [index, moment] of moments.moments.entries()) {
    let size = moments.base.length;
    for (const [start, end, text] of moment.edits) size += text.length - (end - start);
    if (size < MIN_FIGURE_BYTES) {
      problems.push(
        `${label} draws only ${size} bytes at moment ${index + 1}, under the ${MIN_FIGURE_BYTES} floor: the components rendered but the workspace probably did not reach them.`,
      );
    }
  }
  for (const needle of needles) {
    if (!moments.base.includes(needle)) problems.push(`${label} does not hold ${JSON.stringify(needle)}.`);
  }
  return problems;
}

/** Why a figure's page, which the hero fills with its moments, is not what it must be; empty when it is. */
export function pageProblems(html, label) {
  const problems = [];
  if (!/<div id="root"><\/div>/.test(html)) problems.push(`${label} has no empty root for the hero to fill.`);
  if (!/<link[^>]+rel="stylesheet"/.test(html)) {
    problems.push(`${label} links no stylesheet, so the app's markup would draw as unstyled divs.`);
  }
  if (/<script/i.test(html)) problems.push(`${label} ships a <script>; the hero's pages hold none, the hero writes into them.`);
  return problems;
}
