import { defineConfig } from "astro/config";
import sitemap from "@astrojs/sitemap";
import mdx from "@astrojs/mdx";
import react from "@astrojs/react";
import { webUiAlias, webUiReactBridge, WEB_UI_ROOT } from "./src/lib/web-ui-alias.mjs";
import pagefind from "astro-pagefind";
import tailwindcss from "@tailwindcss/vite";
import { unified } from "@astrojs/markdown-remark";
import rehypeSlug from "rehype-slug";
import rehypeAutolinkHeadings from "rehype-autolink-headings";
import rehypeProseImages from "./src/lib/rehype-prose-images.mjs";
import remarkGemoji from "remark-gemoji";
import remarkAdmonitions from "./src/lib/remark-admonitions.mjs";
import remarkGraphviz from "./src/lib/remark-graphviz.mjs";
import { stampHeroStill } from "./src/lib/heroStill.mjs";

export default defineConfig({
  site: "https://getdux.app",
  output: "static",
  trailingSlash: "ignore",
  // mdx() inherits the markdown config below, and pagefind() indexes only pages
  // carrying `data-pagefind-body` (the docs and blog layouts), so the homepage stays out.
  integrations: [
    mdx(),
    // React is here only for the homepage's web-UI figure: no page carries a
    // `client:*` directive, so no React runtime reaches a visitor.
    react(),
    pagefind(),
    // Newsletter status pages are `noindex`, and /figure/ is an embed target
    // rather than a destination, so both stay out of the sitemap.
    sitemap({
      filter: (page) =>
        !page.endsWith("/rss.xml") &&
        !page.includes("/newsletter/") &&
        !page.includes("/figure/"),
    }),
    // Says in the build what the hero's still on phones would be taken from, for the script
    // that takes it.
    stampHeroStill(),
  ],
  build: {
    inlineStylesheets: "auto",
  },
  // Tailwind 4 through its Vite plugin: under Vite 8 the PostCSS one's bundled
  // postcss-import resolves `@import "tailwindcss"` as a relative file and fails.
  vite: {
    plugins: [webUiReactBridge(), tailwindcss()],
    server: {
      fs: {
        // Vite resolves a module outside its root but refuses to SERVE its files, and the
        // figure loads real assets from the app's dependencies; only the app's directory is added.
        allow: [".", WEB_UI_ROOT],
      },
    },
    // The figure resolves through the app's own `@` alias, and every React copy
    // must collapse to one; `vitest.config.ts` shares this so the drift guard renders it the same.
    resolve: { alias: webUiAlias() },
    build: {
      // Match Tailwind's own compile targets: Vite 8 minifies with Lightning CSS against a
      // newer default target and strips the `-webkit-` prefixes Tailwind emits and the sticky
      // header's blur needs. Stating the floor keeps them in.
      cssTarget: ["safari16.4", "chrome111", "firefox128", "edge111"],
    },
  },
  markdown: {
    // GitHub's dark theme is calibrated for the near-black panels; shikiConfig and
    // syntaxHighlight stay at the markdown level, from where Astro forwards them.
    shikiConfig: { theme: "github-dark-default", wrap: false },
    // Astro 6 deprecated top-level markdown.rehypePlugins/remarkPlugins in
    // favor of a processor built with unified() from @astrojs/markdown-remark.
    processor: unified({
      // Emoji shortcodes operate on text nodes only, so code spans stay literal;
      // remarkGraphviz runs last because it replaces its nodes with raw HTML.
      remarkPlugins: [remarkGemoji, remarkAdmonitions, remarkGraphviz],
      rehypePlugins: [
        // Give every heading a stable slug id, then append a clickable "#" anchor;
        // the ids also power docs search's heading deep links (see DocsSearch.astro).
        rehypeSlug,
        [
          rehypeAutolinkHeadings,
          {
            behavior: "append",
            properties: {
              className: ["heading-anchor"],
              ariaHidden: "true",
              tabIndex: -1,
            },
            // Empty anchor: the visible "#" is added via CSS so it never leaks
            // into the heading text that the table of contents is built from.
            content: { type: "element", tagName: "span", properties: {}, children: [] },
          },
        ],
        // Markdown image upgrades: `#left|#right|#center|#full` alignment via
        // the URL hash, plus a <picture>/webp wrapper for local raster images.
        rehypeProseImages,
      ],
    }),
  },
});
