/// <reference types="vitest/config" />
import path from "path"
import tailwindcss from "@tailwindcss/vite"
import react from "@vitejs/plugin-react"
import { defineConfig } from "vite"

export default defineConfig({
  base: "./",
  plugins: [react(), tailwindcss()],
  resolve: { alias: { "@": path.resolve(__dirname, "./src") } },
  test: { setupFiles: ["./src/testSetup.ts"] },
  build: {
    outDir: "dist",
    rolldownOptions: {
      output: {
        // Split React out of the entry chunk to stay under Vite's 500KB warning;
        // `[\\/]` matches path separators portably per rolldown's `codeSplitting.groups`.
        codeSplitting: {
          groups: [
            {
              name: "react-vendor",
              test: /node_modules[\\/](react|react-dom|scheduler)[\\/]/,
            },
          ],
        },
      },
    },
  },
})
