import { Bot } from "lucide-react"
import type { SVGProps } from "react"

import { PROVIDER_MARK_BODIES } from "@/components/providerMarkAssets"
import type { ProviderMark } from "@/lib/providerMark"

/// The one place the browser draws what a provider stands for: the tool's own
/// mark when dux recognises the program it runs, the robot everywhere else.
/// The mark is one transformed group in currentColor inside a 24x24 box, so it
/// takes the same size and colour classes as the robot; it is decorative and
/// carries no spoken label, as the robot does not.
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
