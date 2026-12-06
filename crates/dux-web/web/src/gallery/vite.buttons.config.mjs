// The button sample page's Vite config. The app's own plugins and alias, with
// its cache under /tmp so the preview container can serve the checkout's
// sources read-only. The shipped build reads vite.config.ts and never this.
import path from "node:path"
import { fileURLToPath } from "node:url"

import tailwindcss from "@tailwindcss/vite"
import react from "@vitejs/plugin-react"
import { defineConfig } from "vite"

const src = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..")

export default defineConfig({
  plugins: [react(), tailwindcss()],
  resolve: { alias: { "@": src } },
  cacheDir: "/tmp/dux-buttons-vite",
  server: { host: "0.0.0.0", port: 8796, strictPort: true },
})
