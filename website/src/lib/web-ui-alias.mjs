import { createRequire } from "node:module"
import { fileURLToPath } from "node:url"

// Aliases that let the homepage figure import the web app's real React components
// from `crates/dux-web/web/src` under the app's own `@/…` alias and one React copy.

const here = (p) => fileURLToPath(new URL(p, import.meta.url))

export const WEB_UI_SRC = here("../../../crates/dux-web/web/src")
export const WEB_UI_MODULES = here("../../../crates/dux-web/web/node_modules")
// The app's project root, which the dev server must be allowed to read: its
// components pull real assets out of the app's dependencies.
export const WEB_UI_ROOT = here("../../../crates/dux-web/web")

// ESM facades around the app's CommonJS React: aliasing those packages straight to
// files makes Vite's dev SSR runner inline them as ESM and `module is not defined`.
const BRIDGE_ROOT = here("./web-ui-react-bridge")

const reactEntries = new Map([
  [BRIDGE_ROOT + "/react.mjs", WEB_UI_MODULES + "/react/index.js"],
  [BRIDGE_ROOT + "/react-jsx-runtime.mjs", WEB_UI_MODULES + "/react/jsx-runtime.js"],
  [BRIDGE_ROOT + "/react-jsx-dev-runtime.mjs", WEB_UI_MODULES + "/react/jsx-dev-runtime.js"],
  [BRIDGE_ROOT + "/react-dom.mjs", WEB_UI_MODULES + "/react-dom/index.js"],
  [BRIDGE_ROOT + "/react-dom-client.mjs", WEB_UI_MODULES + "/react-dom/client.js"],
  [BRIDGE_ROOT + "/react-dom-server.mjs", WEB_UI_MODULES + "/react-dom/server.js"],
])

export function webUiAlias() {
  // Put subpaths before package names: Vite aliases also match `find/…`, so a
  // bare `react` entry placed first would swallow `react/jsx-runtime`.
  return [
    { find: "@", replacement: WEB_UI_SRC },
    { find: "react/jsx-runtime", replacement: BRIDGE_ROOT + "/react-jsx-runtime.mjs" },
    { find: "react/jsx-dev-runtime", replacement: BRIDGE_ROOT + "/react-jsx-dev-runtime.mjs" },
    { find: "react-dom/client", replacement: BRIDGE_ROOT + "/react-dom-client.mjs" },
    { find: "react-dom/server", replacement: BRIDGE_ROOT + "/react-dom-server.mjs" },
    { find: "react", replacement: BRIDGE_ROOT + "/react.mjs" },
    { find: "react-dom", replacement: BRIDGE_ROOT + "/react-dom.mjs" },
  ]
}

/**
 * The aliases for rendering the figures: the app's own, with its lazily loaded terminal
 * module replaced by the figures' stand-in, since xterm cannot run in a build-time render.
 */
export function figureAlias() {
  return [
    { find: "@/components/LazyTerminalPane", replacement: here("../figure/FigureTerminalStack.tsx") },
    ...webUiAlias(),
  ]
}

/**
 * The Vite plugin that turns the site-owned bridge modules into SSR-safe ESM
 * facades around the app's CommonJS React entry points.
 */
export function webUiReactBridge() {
  const require = createRequire(import.meta.url)

  return {
    name: "web-ui-react-bridge",
    enforce: "pre",
    transform(_code, id, options) {
      const target = reactEntries.get(id)
      if (!target || !options?.ssr) return

      const names = Object.keys(require(target)).filter(
        (name) => name !== "default" && /^[$A-Z_a-z][$\w]*$/.test(name),
      )

      return [
        'import { createRequire } from "node:module"',
        `const value = createRequire(import.meta.url)(${JSON.stringify(target)})`,
        "export default value",
        ...names.map((name) => `export const ${name} = value.${name}`),
      ].join("\n")
    },
  }
}
