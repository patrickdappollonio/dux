/** Flattens an open menu's rendered children into readable strings (`---`, `reason: ...`, or text) for layout assertions. */
export function menuLayout(menu: HTMLElement): string[] {
  return Array.from(menu.children).map((el) => {
    if (el.getAttribute("role") === "separator") return "---"
    if (el.getAttribute("data-slot") === "menu-reason-group") {
      return `reason: ${el.textContent ?? ""}`
    }
    return (el.textContent ?? "").trim()
  })
}

export function separatorProblems(layout: readonly string[]): string[] {
  const problems: string[] = []
  if (layout[0] === "---") problems.push("starts on a separator")
  if (layout[layout.length - 1] === "---") problems.push("ends on a separator")
  layout.forEach((entry, i) => {
    if (entry === "---" && layout[i + 1] === "---") problems.push(`two separators at ${i}`)
  })
  return problems
}
