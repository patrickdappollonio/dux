import { MobileShell } from "@/components/MobileShell"

// The hero's phone: the app's own phone screen for the selected agent, rendered at build
// time like `WebUIFigure`; `FigureTerminalStack` stands in for the terminal that xterm draws.
export function PhoneFigure() {
  return (
    <div className="flex h-svh min-h-0 flex-col overflow-hidden bg-background">
      <MobileShell />
    </div>
  )
}
