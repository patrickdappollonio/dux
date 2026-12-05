export async function refusalDetail(resp: Response): Promise<string> {
  const detail = (await resp.text().catch(() => "")).trim()
  return detail || `request failed (${resp.status})`
}
