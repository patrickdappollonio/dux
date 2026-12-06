/** A class token that would give a link in a line a box or line height of its own. */
export function takesSpaceInText(token: string): boolean {
  const parts = splitVariants(token)
  const descendant = parts.slice(0, -1).some((part) => part === "*" || /^\[&[^:\]]/.test(part))
  if (descendant) return false
  const base = parts[parts.length - 1].replace(/^[-!]+|!$/g, "")
  if (/^[pm][xytrblse]?-/.test(base)) return true
  if (base.startsWith("size-") || base.startsWith("min-h-")) return true
  if (base.startsWith("h-") && base !== "h-auto") return true
  if (/^(?:inline-block|inline-flex|inline-grid|block|flex|grid|table)$/.test(base)) return true
  return base.startsWith("leading-") && !/^leading-\[?inherit\]?$/.test(base)
}

function splitVariants(token: string): string[] {
  const parts: string[] = []
  let depth = 0
  let start = 0
  for (let i = 0; i < token.length; i++) {
    const ch = token[i]
    if (ch === "[" || ch === "(") depth++
    else if (ch === "]" || ch === ")") depth--
    else if (ch === ":" && depth === 0) {
      parts.push(token.slice(start, i))
      start = i + 1
    }
  }
  parts.push(token.slice(start))
  return parts
}
