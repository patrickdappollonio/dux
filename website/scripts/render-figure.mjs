// Renders the web-UI figures, a prep step run before `astro dev` and `astro build`: the
// demo's still to `src/figure/figure.html`, and the hero's moments of the recording, the
// first whole and the rest as edits to it, to `src/figure/moments.json` and, for the phone,
// `src/figure/phone-moments.json`. It runs outside the Astro page so the components
// and the store seed share one module graph; as separate instances the tree renders
// without its workspace.
import { spawnSync } from "node:child_process";
import { existsSync } from "node:fs";
import { writeFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { createServer } from "vite";

import { MIN_FIGURE_BYTES, momentsProblems } from "../src/lib/figure-checks.mjs";
import { figureAlias, webUiReactBridge } from "../src/lib/web-ui-alias.mjs";

const APP = fileURLToPath(new URL("../../crates/dux-web/web/", import.meta.url));
const OUT = fileURLToPath(new URL("../src/figure/figure.html", import.meta.url));
const MOMENTS_OUT = fileURLToPath(new URL("../src/figure/moments.json", import.meta.url));
const PHONE_OUT = fileURLToPath(new URL("../src/figure/phone-moments.json", import.meta.url));

// A fresh clone lacks the sibling app's dependencies; `npm ci` is idempotent, so
// install here. Install only, never `npm run build`: the figure renders from source.
if (!existsSync(APP + "node_modules/react/index.js")) {
  if (!existsSync(APP + "package.json")) {
    console.error(
      "render-figure: crates/dux-web/web is missing from this checkout, so the " +
        "figure cannot be rendered. This should not happen in a clone.",
    );
    process.exit(1);
  }

  console.log("render-figure: installing the dux web app's dependencies (first run only)...");
  const lockfile = existsSync(APP + "package-lock.json");
  const install = spawnSync("npm", [lockfile ? "ci" : "install", "--no-audit", "--no-fund"], {
    cwd: APP,
    stdio: "inherit",
  });
  if (install.status !== 0) {
    console.error(
      "render-figure: installing the dux web app's dependencies failed. Run " +
        "`cd crates/dux-web/web && npm ci` to see why.",
    );
    process.exit(1);
  }
}

const server = await createServer({
  configFile: false,
  root: fileURLToPath(new URL("..", import.meta.url)),
  logLevel: "silent",
  appType: "custom",
  server: { middlewareMode: true, hmr: false },
  plugins: [webUiReactBridge()],
  resolve: { alias: figureAlias() },
  oxc: { jsx: { runtime: "automatic" } },
});

try {
  const react = await server.ssrLoadModule("react");
  const { renderToStaticMarkup } = await server.ssrLoadModule("react-dom/server");
  const { seedFigureWorkspace } = await server.ssrLoadModule("/src/figure/seed.ts");
  const { MOMENTS, STILL_AT, DIFF_AT } = await server.ssrLoadModule("/src/figure/workspace.ts");
  const { OUTPUT_CUT, PHONE_OUTPUT_CUT } = await server.ssrLoadModule("/src/lib/recordingMoments.ts");
  const { WebUIFigure } = await server.ssrLoadModule("/src/figure/WebUIFigure.tsx");
  const { TourTerminal, terminalCss } = await server.ssrLoadModule("/src/figure/TourTerminal.tsx");
  const { PhoneFigure } = await server.ssrLoadModule("/src/figure/PhoneFigure.tsx");
  const { editsFrom } = await server.ssrLoadModule("/src/lib/webMoments.ts");
  const h = react.createElement;

  // Seed before rendering: the components read the store, so it has to hold the
  // workspace by the time React is asked for markup.
  seedFigureWorkspace();
  const html =
    `<style>${terminalCss}</style>` +
    renderToStaticMarkup(h(WebUIFigure, { terminal: h(TourTerminal, { at: STILL_AT }) }));

  // The hero plays the recording into the terminal's place itself.
  const slot = h("div", { "data-hero-term": "", className: "h-full min-h-0 overflow-hidden bg-background" });
  const rendered = MOMENTS.map((moment) => {
    seedFigureWorkspace(moment);
    return renderToStaticMarkup(h(WebUIFigure, { terminal: slot }));
  });
  const asMoments = (pages, cut) => ({
    base: pages[0],
    moments: MOMENTS.map((moment, i) => ({ at: moment.at, edits: editsFrom(pages[0], pages[i]) })),
    cut,
    diffAt: DIFF_AT,
  });
  const moments = asMoments(rendered, OUTPUT_CUT);
  // The phone in the hero: the app's phone screen for the agent selected at each moment.
  const phone = asMoments(
    MOMENTS.map((moment) => {
      seedFigureWorkspace(moment);
      return renderToStaticMarkup(h(PhoneFigure));
    }),
    PHONE_OUTPUT_CUT,
  );

  // A render far smaller than a real one means the tree collapsed or the seed
  // did not land. Refuse to overwrite a good artifact with that.
  // The hero's pages are held to the same floor, at every moment.
  const collapsed = [
    ...(html.length < MIN_FIGURE_BYTES
      ? [`rendered only ${html.length} bytes, under the ${MIN_FIGURE_BYTES} floor. The components rendered but the workspace probably did not reach them.`]
      : []),
    ...momentsProblems(moments, "the web UI's moments"),
    ...momentsProblems(phone, "the phone's moments"),
  ];
  if (collapsed.length > 0) {
    for (const problem of collapsed) console.error(`render-figure: ${problem}`);
    process.exit(1);
  }

  await writeFile(OUT, html);
  console.log(`render-figure: wrote src/figure/figure.html (${html.length} bytes).`);
  const json = JSON.stringify(moments);
  await writeFile(MOMENTS_OUT, json);
  console.log(`render-figure: wrote src/figure/moments.json (${MOMENTS.length} moments, ${json.length} bytes).`);
  const phoneJson = JSON.stringify(phone);
  await writeFile(PHONE_OUT, phoneJson);
  console.log(`render-figure: wrote src/figure/phone-moments.json (${phoneJson.length} bytes).`);
} finally {
  await server.close();
}
