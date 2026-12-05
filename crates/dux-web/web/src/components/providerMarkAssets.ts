import agy from "@/assets/provider-marks/agy.svg?raw"
import amp from "@/assets/provider-marks/amp.svg?raw"
import auggie from "@/assets/provider-marks/auggie.svg?raw"
import claude from "@/assets/provider-marks/claude.svg?raw"
import cline from "@/assets/provider-marks/cline.svg?raw"
import codex from "@/assets/provider-marks/codex.svg?raw"
import copilot from "@/assets/provider-marks/copilot.svg?raw"
import cursorAgent from "@/assets/provider-marks/cursor-agent.svg?raw"
import droid from "@/assets/provider-marks/droid.svg?raw"
import gemini from "@/assets/provider-marks/gemini.svg?raw"
import goose from "@/assets/provider-marks/goose.svg?raw"
import grok from "@/assets/provider-marks/grok.svg?raw"
import kilo from "@/assets/provider-marks/kilo.svg?raw"
import kimi from "@/assets/provider-marks/kimi.svg?raw"
import kiroCli from "@/assets/provider-marks/kiro-cli.svg?raw"
import opencode from "@/assets/provider-marks/opencode.svg?raw"
import qwen from "@/assets/provider-marks/qwen.svg?raw"
import vibe from "@/assets/provider-marks/vibe.svg?raw"
import type { ProviderMark } from "@/lib/providerMark"

/** Raw SVG strings loaded via Vite `?raw`: marks inherit `currentColor`, so
 * they are rendered inline rather than as `<img>` URLs. */
export const PROVIDER_MARK_SOURCES = {
  agy,
  amp,
  auggie,
  claude,
  cline,
  codex,
  copilot,
  "cursor-agent": cursorAgent,
  droid,
  gemini,
  goose,
  grok,
  kilo,
  kimi,
  "kiro-cli": kiroCli,
  opencode,
  qwen,
  vibe,
} satisfies Record<ProviderMark, string>

function bodyOf(raw: string): string {
  return raw.replace(/^<svg[^>]*>/, "").replace(/<\/svg>\s*$/, "")
}

/** Inner `<g>` markup stripped from each raw SVG file for inline `<svg>` rendering. */
export const PROVIDER_MARK_BODIES = {
  agy: bodyOf(agy),
  amp: bodyOf(amp),
  auggie: bodyOf(auggie),
  claude: bodyOf(claude),
  cline: bodyOf(cline),
  codex: bodyOf(codex),
  copilot: bodyOf(copilot),
  "cursor-agent": bodyOf(cursorAgent),
  droid: bodyOf(droid),
  gemini: bodyOf(gemini),
  goose: bodyOf(goose),
  grok: bodyOf(grok),
  kilo: bodyOf(kilo),
  kimi: bodyOf(kimi),
  "kiro-cli": bodyOf(kiroCli),
  opencode: bodyOf(opencode),
  qwen: bodyOf(qwen),
  vibe: bodyOf(vibe),
} satisfies Record<ProviderMark, string>
