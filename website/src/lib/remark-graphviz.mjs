// Renders ```dot fenced blocks in Markdown as diagrams instead of code, laid out at
// build time through Graphviz-WASM (see src/lib/graphviz.mjs), so the page ships inline
// SVG and no JavaScript. Everything after the language word becomes the caption and the
// SVG's accessible name; the transformer is async because the WASM module loads so.

import { renderDiagram } from "./graphviz.mjs";

const LANGUAGES = new Set(["dot", "graphviz"]);

function collect(node, found) {
  if (!node || !Array.isArray(node.children)) return;
  for (const child of node.children) {
    if (child.type === "code" && LANGUAGES.has((child.lang || "").toLowerCase())) {
      found.push(child);
    }
    collect(child, found);
  }
}

export default function remarkGraphviz() {
  return async (tree) => {
    const blocks = [];
    collect(tree, blocks);
    if (blocks.length === 0) return;

    // Sequential rather than parallel: Graphviz-WASM is one shared instance and
    // a build has a handful of diagrams, so there is nothing to win by racing.
    for (const node of blocks) {
      const caption = (node.meta || "").trim();
      const html = await renderDiagram(node.value, { caption });
      node.type = "html";
      node.value = html;
      delete node.lang;
      delete node.meta;
    }
  };
}
