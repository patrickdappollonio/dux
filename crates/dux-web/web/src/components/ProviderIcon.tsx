import { Bot } from "lucide-react"
import type { SVGProps } from "react"

import { PROVIDER_MARK_BODIES } from "@/components/providerMarkAssets"
import type { ProviderMark } from "@/lib/providerMark"

// Renders a recognised provider's static SVG mark (24x24, currentColor) or
// falls back to the generic robot icon when `mark` is null.
export function ProviderIcon({
  mark,
  className,
  ...props
}: { mark: ProviderMark | null } & SVGProps<SVGSVGElement>) {
  if (mark === null) {
    return <Bot className={className} data-provider-mark="robot" {...props} />
  }
  return (
    <svg
      xmlns="http://www.w3.org/2000/svg"
      viewBox="0 0 24 24"
      width={24}
      height={24}
      aria-hidden="true"
      data-provider-mark={mark}
      className={className}
      {...props}
      dangerouslySetInnerHTML={{ __html: PROVIDER_MARK_BODIES[mark] }}
    />
  )
}
