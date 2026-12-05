import { Spinner } from "@/components/Spinner"

export function LoadingPane() {
  return (
    <div className="flex h-full items-center justify-center text-muted-foreground">
      <Spinner kind="ring" size="lg" />
    </div>
  )
}
