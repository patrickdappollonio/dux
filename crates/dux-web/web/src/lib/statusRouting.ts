/** Workspace shows all server-filtered statuses; standalone editors allow any non-`"all"` scope for forward compatibility. */
export function statusToastAllowed(
  scope: unknown,
  standaloneEditor: boolean,
): boolean {
  if (!standaloneEditor) return true
  if (scope === undefined || scope === null) return false
  return scope !== "all"
}
