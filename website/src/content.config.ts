import { defineCollection, z } from "astro:content";
import { glob } from "astro/loaders";

// Docs are Markdown files in `website/docs/`; a new `.md` or `.mdx` with frontmatter becomes
// a page at `/docs/<filename>`, and the sidebar, anchors and table of contents come from
// the file and its headings.
const docs = defineCollection({
  loader: glob({ pattern: "**/*.{md,mdx}", base: "./docs" }),
  schema: z.object({
    // Page title. Shown as the <h1>, the browser tab, and the sidebar label.
    title: z.string(),
    // One-sentence summary. Used for the meta description and the docs index.
    description: z.string(),
    // Sidebar section this page belongs under. Pages with the same group are
    // listed together.
    group: z.string().default("Guides"),
    // Sort order within a group and across groups. Lower floats to the top.
    order: z.number().default(100),
    // The file a fix to this page goes in, relative to the repo root, for the "Edit
    // this page" link when the page is generated rather than hand-written; left out,
    // the link points at the page's own file.
    editSource: z.string().optional(),
  }),
});

// Blog posts are plain Markdown files in `website/blog/`; a new `.md` with frontmatter
// becomes a post at `/blog/<filename>`, listed on the blog index, in the RSS feed, in
// search and in the homepage teaser. Posts are a flat reverse-chronological feed
// ordered by `pubDate`.
const blog = defineCollection({
  loader: glob({ pattern: "**/*.{md,mdx}", base: "./blog" }),
  schema: z.object({
    // Post title. Shown as the <h1>, the browser tab, and the list label.
    title: z.string(),
    // One-sentence summary. Used for the meta description, the blog index, the
    // RSS item description, and the homepage teaser.
    description: z.string(),
    // Post author, defaulting to the maintainer. Known authors (see src/lib/authors.ts)
    // get their byline auto-linked; add a contributor there rather than repeating their URL.
    author: z.string().default("Patrick D'appollonio"),
    // Publish date. Drives reverse-chronological sort order and the RSS
    // pubDate. `coerce` lets the frontmatter write a plain `2026-06-08` string.
    pubDate: z.coerce.date(),
    // Optional last-updated date. When present, shown as "Updated …" under the
    // title.
    updatedDate: z.coerce.date().optional(),
    // Drafts are excluded from the index, RSS, sitemap, and search. They still
    // build, so you can preview one by visiting its URL directly during dev.
    draft: z.boolean().default(false),
  }),
});

export const collections = { docs, blog };
