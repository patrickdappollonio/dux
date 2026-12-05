// Pure model for `CustomizeWebappDialog.tsx`.

import type { LucideIcon } from "lucide-react"
import { Bell, Bot, Keyboard, Palette, Shield, SquareTerminal } from "lucide-react"

import { haystackHas, normalizeQuery } from "@/lib/agentSearch"
import { inlineCodeDisplayText } from "@/lib/inlineMarkdown"
import {
  SETTING_TOPICS,
  SURFACE_LABEL,
  type SettingDescriptor,
  type SettingTopic,
  type SettingValue,
} from "@/lib/settingsDescriptors"

// Empty identity fields resolve on the server to `d.default`.
function comparable(d: SettingDescriptor, v: SettingValue): SettingValue {
  return d.writeTarget === "identity" && v === "" ? d.default : v
}

export function sameValue(d: SettingDescriptor, a: SettingValue, b: SettingValue): boolean {
  return comparable(d, a) === comparable(d, b)
}

// Identity fields reset to `""` so config omits them and follows shipped
// defaults; an explicit default value still compares equal and stays put.
export function resetValue(d: SettingDescriptor): SettingValue {
  return d.writeTarget === "identity" ? "" : d.default
}

export function valueText(d: SettingDescriptor, value: SettingValue): string {
  const v = comparable(d, value)
  switch (d.control.kind) {
    case "bool":
      return v ? "On" : "Off"
    case "number":
      return d.control.unit ? `${v} ${d.control.unit}` : String(v)
    case "enum": {
      const opt = d.control.options.find((o) => o.value === v)
      return opt?.label ?? String(v)
    }
    case "enum-dynamic":
      return String(v)
    case "text":
      return v === "" ? "empty" : String(v)
    case "favicon":
      return v === "" ? "Original" : String(v).charAt(0).toUpperCase() + String(v).slice(1)
    case "password":
      return "no password"
  }
}

export function defaultValueText(d: SettingDescriptor): string {
  return valueText(d, d.default)
}

export function zeroText(d: SettingDescriptor): string | null {
  return d.control.kind === "number" && d.control.zeroMeaning
    ? `0 = ${d.control.zeroMeaning}`
    : null
}

export type View = "changed" | SettingTopic

export const TOPIC_ICON: Record<SettingTopic, LucideIcon> = {
  look: Palette,
  typing: Keyboard,
  attention: Bell,
  agents: Bot,
  network: Shield,
  tui: SquareTerminal,
}

export const CHANGED_LABEL = "Changed from default"

export function topicLabel(topic: SettingTopic): string {
  return SETTING_TOPICS.find((t) => t.id === topic)?.label ?? topic
}

export function rowMeta(
  d: SettingDescriptor,
  changed: boolean,
  showTopic: boolean,
): { text: string; searched: boolean }[] {
  const surface = SURFACE_LABEL[d.surface]
  const topic = topicLabel(d.topic)
  const parts = [{ text: surface, searched: showTopic && topic === surface }]
  if (changed) parts.push({ text: `default ${defaultValueText(d)}`, searched: false })
  if (showTopic && topic !== surface) parts.push({ text: topic, searched: true })
  return parts
}

export function settingsLabel(count: number): string {
  return count === 1 ? "1 setting" : `${count} settings`
}

// "A", "A and B", "A, B and C".
export function listNames(names: string[]): string {
  if (names.length <= 1) return names.join("")
  return `${names.slice(0, -1).join(", ")} and ${names[names.length - 1]}`
}

export function searchWords(query: string): string[] {
  return normalizeQuery(query).split(/\s+/).filter((w) => w !== "")
}

export function rowMatches(fields: string[], words: string[]): boolean {
  return words.every((word) => haystackHas(word, ...fields))
}

// `extra` entries are backticked source copy, matching the row's rendered sentences.
export function settingSearchFields(
  d: SettingDescriptor,
  lock: string | null,
  extra: string[],
): string[] {
  const fields = [
    d.label,
    inlineCodeDisplayText(lock ?? d.description),
    d.key,
    topicLabel(d.topic),
    ...(d.control.kind === "enum" ? d.control.options.map((o) => o.label) : []),
    ...extra.map(inlineCodeDisplayText),
  ]
  const zero = zeroText(d)
  if (zero) fields.push(zero)
  return fields
}

type SettingsGroup = Record<string, SettingValue>

export interface SettingsBody {
  ui?: SettingsGroup
  capabilities?: SettingsGroup
  defaults?: SettingsGroup
}

// Untouched groups are omitted rather than sent empty so the server writes only changed ones.
function settingsBody(groups: Required<SettingsBody>): SettingsBody | null {
  const changed = (rows: SettingsGroup) =>
    Object.keys(rows).length ? rows : undefined
  const body: SettingsBody = {
    ui: changed(groups.ui),
    capabilities: changed(groups.capabilities),
    defaults: changed(groups.defaults),
  }
  if (!body.ui && !body.capabilities && !body.defaults) return null
  return body
}

// Builds write payloads for entries that differ from `originalOf(d)`.
// `originalOf` must reflect live overrides so toggling back from a stale bootstrap value is not skipped.
export function buildWrites(
  entries: [SettingDescriptor, SettingValue][],
  originalOf: (d: SettingDescriptor) => SettingValue,
): {
  identity: { title?: string; favicon?: string } | null
  settings: SettingsBody | null
  changesPane: boolean | null
  github: boolean | null
  tailscale: string | null
} {
  const identity: { title?: string; favicon?: string } = {}
  const ui: SettingsGroup = {}
  const capabilities: SettingsGroup = {}
  const defaults: SettingsGroup = {}
  let changesPane: boolean | null = null
  let tailscale: string | null = null
  let github: boolean | null = null
  for (const [d, value] of entries) {
    // The unchanged-row skip. The `github` target posts to a blind read-and-FLIP
    // endpoint, so emitting an unchanged row would invert the setting.
    if (sameValue(d, value, originalOf(d))) continue
    // The password has its own path (`savePassword`) and never rides a batch.
    if (d.writeTarget === "password") continue
    if (d.writeTarget === "identity") {
      const field = d.key.split(".")[1] as "title" | "favicon"
      identity[field] = value as string
    } else if (d.writeTarget === "changesPane") {
      changesPane = value as boolean
    } else if (d.writeTarget === "github") {
      github = value as boolean
    } else if (d.writeTarget === "tailscale") {
      tailscale = value as string
    } else {
      const [group, field] = d.key.split(".")
      // The single flip point for an `inverted` row: everything upstream, the seed,
      // the switch and the unchanged-row skip, works in shown values only.
      const wire = d.inverted ? !(value as boolean) : value
      if (group === "capabilities") capabilities[field] = wire
      else if (group === "defaults") defaults[field] = wire
      else ui[field] = wire
    }
  }
  return {
    identity: Object.keys(identity).length ? identity : null,
    settings: settingsBody({ ui, capabilities, defaults }),
    changesPane,
    github,
    tailscale,
  }
}
