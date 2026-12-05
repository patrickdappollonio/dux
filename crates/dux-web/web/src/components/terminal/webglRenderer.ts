// Prefers xterm's WebGL renderer so box-drawing/block glyphs (U+2500-U+259F) tile
// without fractional-cell seams, falling back to DOM if WebGL2 is absent or fails.
import { WebglAddon } from "@xterm/addon-webgl"
import type { Terminal } from "@xterm/xterm"

import type { Disposable } from "./channels"

export type RendererChoice =
  | { renderer: "webgl" }
  | { renderer: "dom"; reason: "no-webgl2" | "gl-gave-up" }

export type RendererEnv = {
  webgl2: boolean
  glGaveUp: boolean
}

export function chooseTerminalRenderer(env: RendererEnv): RendererChoice {
  if (env.glGaveUp) return { renderer: "dom", reason: "gl-gave-up" }
  if (!env.webgl2) return { renderer: "dom", reason: "no-webgl2" }
  return { renderer: "webgl" }
}

// Page-scoped: a GPU failure affects every pane in the tab.
let glGaveUp = false

export function noteGlGaveUp(): void {
  glGaveUp = true
}

export function hasGlGivenUp(): boolean {
  return glGaveUp
}

export function resetGlGaveUpForTests(): void {
  glGaveUp = false
}

// Probes for WebGL2 and immediately releases the context so the probe does not
// count toward the browser's per-page GL context cap.
export function detectWebgl2(): boolean {
  try {
    const canvas = document.createElement("canvas")
    const gl = canvas.getContext("webgl2")
    if (!gl) return false
    gl.getExtension("WEBGL_lose_context")?.loseContext()
    return true
  } catch {
    return false
  }
}

export type ContextLossSource = Disposable & {
  onContextLoss: (listener: () => void) => unknown
}

export function wireContextLoss(
  addon: ContextLossSource,
  onLoss?: () => void,
): void {
  addon.onContextLoss(() => {
    noteGlGaveUp()
    addon.dispose()
    onLoss?.()
    console.warn(
      "dux: the terminal's WebGL context was lost; falling back to the DOM renderer",
    )
  })
}

// Promotes the element to a compositing layer so fractional-DPR movement does not
// trigger the WebGL addon's device-pixel-content-box ResizeObserver and flash blank.
export function pinDevicePixelBox(element: HTMLElement): void {
  element.style.willChange = "transform"
}

export function releaseDevicePixelBox(element: HTMLElement): void {
  element.style.removeProperty("will-change")
}

// Attaches WebGL over an open terminal, or returns null to stay on DOM.
// Static import (inside the lazy terminal chunk) avoids async-attach unmount races.
export function attachWebglRenderer(
  term: Terminal,
  container: HTMLElement,
): Disposable | null {
  const choice = chooseTerminalRenderer({
    webgl2: detectWebgl2(),
    glGaveUp: hasGlGivenUp(),
  })
  if (choice.renderer === "dom") return null

  try {
    const addon = new WebglAddon()
    // Wired before loadAddon so context loss during activation is caught.
    wireContextLoss(addon, () => releaseDevicePixelBox(container))
    term.loadAddon(addon)
    pinDevicePixelBox(container)
    return {
      dispose: () => {
        releaseDevicePixelBox(container)
        addon.dispose()
      },
    }
  } catch {
    noteGlGaveUp()
    console.warn(
      "dux: the terminal's WebGL renderer could not start; using the DOM renderer",
    )
    return null
  }
}
