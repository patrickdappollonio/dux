// Maps `md:`/`max-md:` to `data-layout` (set by lib/shellLayout.ts) with `:where` for zero specificity.
// Redefines `max` via a plugin rather than `@custom-variant max-md` so sort order matches Tailwind's breakpoints.
import plugin from "tailwindcss/plugin"

const PHONE_LAYOUT = "&:where(:root[data-layout=\"phone\"] *)"
const COMPUTER_LAYOUT = "&:where(:root[data-layout=\"computer\"] *)"

export default plugin(({ addVariant, matchVariant, theme }) => {
  addVariant("md", COMPUTER_LAYOUT)
  const screens: Record<string, string> = { ...theme("screens") }
  screens.md = PHONE_LAYOUT
  matchVariant(
    "max",
    (value: string) =>
      value === PHONE_LAYOUT ? PHONE_LAYOUT : `@media (width < ${value})`,
    { values: screens },
  )
})
