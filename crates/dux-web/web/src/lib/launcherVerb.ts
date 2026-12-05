// `null` means unloaded and defaults to "new-agent" to avoid flashing "Add project" before the spine arrives.

export type LauncherVerb = "new-agent" | "add-project"

export function launcherVerb(projectCount: number | null): LauncherVerb {
  return projectCount === 0 ? "add-project" : "new-agent"
}
