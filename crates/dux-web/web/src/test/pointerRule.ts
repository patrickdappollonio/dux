import { expect } from "vitest"

// App typecheck has no Node types, so Node's modules are loaded via opaque
// variables and typed minimally here (only tests import this module).
interface FileSystem {
  readFileSync(path: string, encoding: "utf8"): string
}
interface Process {
  cwd(): string
}
const NODE_FS = "node:fs"
const NODE_PROCESS = "node:process"
const { readFileSync } = (await import(/* @vite-ignore */ NODE_FS)) as FileSystem
const { cwd } = (await import(/* @vite-ignore */ NODE_PROCESS)) as Process

/** The selector of the app-wide rule in index.css that gives the pointer. */
export function pointerRuleSelector(): string {
  const css = readFileSync(`${cwd()}/src/index.css`, "utf8")
  const rule = /^(:is\(button[^{]*)\{\s*cursor:\s*pointer;\s*\}/m.exec(css)
  expect(rule, "index.css gives buttons the pointer").not.toBeNull()
  return rule![1].trim()
}
