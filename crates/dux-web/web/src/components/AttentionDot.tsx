import { SimpleTooltip } from "@/components/SimpleTooltip"

const DOT = {
  needs_you: { label: "Needs attention", fill: "bg-cyan-100" },
  failed: { label: "Failed", fill: "bg-dux-error" },
} as const

// Fills match the dot fills in lib/favicon.ts (canvas cannot read Tailwind classes).
export function AttentionDot({ call = "needs_you" }: { call?: keyof typeof DOT }) {
  const { label, fill } = DOT[call]
  return (
    <SimpleTooltip content={label}>
      <span
        aria-label={label}
        className={`size-2 shrink-0 rounded-full ${fill} motion-safe:animate-attention-pulse motion-reduce:animate-none`}
      />
    </SimpleTooltip>
  )
}
