import { defineConfig } from "vitest/config"

import { figureAlias, webUiReactBridge } from "./src/lib/web-ui-alias.mjs"

// The web-UI figure's drift-guard test imports the real components out of
// `crates/dux-web/web/src`, so it shares the Astro build's alias map.
export default defineConfig({
  plugins: [webUiReactBridge()],
  resolve: { alias: figureAlias() },
  // Vite 8 transforms with oxc. The components and this file are `.tsx`, so the
  // automatic JSX runtime has to be stated or the JSX reaches the parser raw.
  oxc: { jsx: { runtime: "automatic" } },
  test: {
    environment: "node",
    include: ["src/**/*.test.{ts,tsx,mjs}"],
  },
})
