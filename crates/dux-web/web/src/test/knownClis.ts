import type { KnownCliEntry } from "@/lib/providersApi"

/** The CLIs dux knows, as `GET /api/v1/providers` lists them. */
export const KNOWN_CLIS: KnownCliEntry[] = [
  { name: "claude", display_name: "Claude", hook_needs_approval: false },
  { name: "codex", display_name: "Codex", hook_needs_approval: true },
  { name: "opencode", display_name: "OpenCode", hook_needs_approval: false },
  { name: "copilot", display_name: "Copilot", hook_needs_approval: false },
  { name: "grok", display_name: "Grok", hook_needs_approval: false },
  { name: "agy", display_name: "Antigravity", hook_needs_approval: false },
]
