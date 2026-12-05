#!/usr/bin/env node
// Post-build guard for the search index, run after `astro build`: proves the
// Pagefind runtime shipped, every docs page and at least one blog page are indexed,
// and the marketing homepage is not. Pagefind stores each indexed page as a
// gzip-compressed JSON fragment, read here without booting the WASM runtime.

import { readdirSync, readFileSync, existsSync, statSync } from "node:fs";
import { gunzipSync } from "node:zlib";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const distDir = resolve(here, "..", "dist");
const pagefindDir = join(distDir, "pagefind");

function fail(message) {
  console.error(`verify-search-index: ${message}`);
  process.exit(1);
}

const runtime = join(pagefindDir, "pagefind.js");
if (!existsSync(runtime)) {
  fail(
    `${runtime} is missing. Did the astro-pagefind integration run during \`astro build\`?`,
  );
}

function findFragments(dir) {
  if (!existsSync(dir)) return [];
  const out = [];
  for (const entry of readdirSync(dir)) {
    const full = join(dir, entry);
    if (statSync(full).isDirectory()) {
      out.push(...findFragments(full));
    } else if (entry.endsWith(".pf_fragment")) {
      out.push(full);
    }
  }
  return out;
}

const fragments = findFragments(pagefindDir);
if (fragments.length === 0) {
  fail(
    "no indexed pages found (no *.pf_fragment files). Is `data-pagefind-body` present on the docs <article>?",
  );
}

// A decompressed fragment is a `pagefind_*` marker followed by a JSON object, so
// each is parsed from the first `{` to the last `}`.
const urls = [];
for (const file of fragments) {
  try {
    const raw = gunzipSync(readFileSync(file)).toString("utf8");
    const start = raw.indexOf("{");
    const end = raw.lastIndexOf("}");
    if (start === -1 || end === -1) {
      fail(`fragment ${file} has no JSON payload.`);
    }
    const json = JSON.parse(raw.slice(start, end + 1));
    if (typeof json.url === "string") urls.push(json.url);
  } catch (error) {
    fail(`could not decode fragment ${file}: ${error.message}`);
  }
}

const norm = (u) => u.replace(/index\.html$/i, "").replace(/\.html$/i, "");
const isDocs = (u) => norm(u).includes("/docs");
const isBlog = (u) => norm(u).includes("/blog");
const isHomepage = (u) => {
  const p = norm(u).split(/[?#]/)[0].replace(/\/+$/, "");
  return p === "" || p === "/";
};

if (!urls.some(isDocs)) {
  fail(
    `no /docs pages are indexed. Indexed URLs: ${JSON.stringify(urls)}`,
  );
}

const docsSource = resolve(here, "..", "docs");
const indexed = new Set(urls.map((u) => norm(u).replace(/\/+$/, "")));
const missing = readdirSync(docsSource)
  .filter((name) => /\.mdx?$/.test(name))
  .map((name) => `/docs/${name.replace(/\.mdx?$/, "")}`)
  .filter((url) => !indexed.has(url));
if (missing.length > 0) {
  fail(
    `these docs pages are not in the search index: ${JSON.stringify(missing)}. Indexed URLs: ${JSON.stringify(urls)}`,
  );
}

if (!urls.some(isBlog)) {
  fail(
    `no /blog pages are indexed. Is \`data-pagefind-body\` present on the blog post <article> (BlogLayout.astro)? Indexed URLs: ${JSON.stringify(urls)}`,
  );
}

const leaked = urls.filter(isHomepage);
if (leaked.length > 0) {
  fail(
    `the homepage leaked into the search index (${JSON.stringify(
      leaked,
    )}). Search scope must stay docs + blog: only docs and blog pages should carry \`data-pagefind-body\`.`,
  );
}

const docsCount = urls.filter(isDocs).length;
const blogCount = urls.filter(isBlog).length;
console.log(
  `verify-search-index: OK, ${docsCount} docs + ${blogCount} blog page(s) indexed, homepage excluded.`,
);
