import { SimpleTooltip } from "@/components/SimpleTooltip"

// Fill matches ATTENTION_DOT_FILL in lib/favicon.ts (canvas cannot read Tailwind classes).
export function AttentionDot() {
  return (
    <SimpleTooltip content="Needs attention">
      <span
        aria-label="Needs attention"
        className="size-2 shrink-0 rounded-full bg-cyan-100 motion-safe:animate-attention-pulse motion-reduce:animate-none"
      />
    </SimpleTooltip>
  )
}
