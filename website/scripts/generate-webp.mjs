#!/usr/bin/env node
// Build step: writes a `.webp` sibling next to every raster image under `public/`,
// so the `<picture>` sources rehype-prose-images emits always resolve. Runs after
// copy-install.mjs, which drops the canonical logo/screenshot it converts.

import sharp from "sharp";
import { readdirSync, statSync, existsSync } from "node:fs";
import { dirname, extname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const publicDir = resolve(here, "..", "public");

const RASTER = new Set([".png", ".jpg", ".jpeg"]);

async function convertTree(dir) {
  for (const entry of readdirSync(dir)) {
    const full = join(dir, entry);
    if (statSync(full).isDirectory()) {
      await convertTree(full);
      continue;
    }
    const ext = extname(entry).toLowerCase();
    if (!RASTER.has(ext)) continue;
    const out = `${full.slice(0, -ext.length)}.webp`;
    await sharp(full).webp({ quality: 82 }).toFile(out);
    console.log(`generate-webp: ${entry} -> ${entry.slice(0, -ext.length)}.webp`);
  }
}

if (!existsSync(publicDir)) {
  console.log("generate-webp: no public/ directory, nothing to do.");
} else {
  await convertTree(publicDir);
}
