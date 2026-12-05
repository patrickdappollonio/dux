export const DEFAULT_INSTANCE_TITLE = "dux"

/** Normalizes `config.server.title`; collapses control whitespace because browsers truncate tab titles at newlines. */
export function resolveInstanceTitle(raw: string | null | undefined): string {
  const normalized = (raw ?? "").replace(/[\r\n\t]+/g, " ").trim()
  return normalized === "" ? DEFAULT_INSTANCE_TITLE : normalized
}
