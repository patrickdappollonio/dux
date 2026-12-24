import { type ReactNode, type Ref, type RefObject } from "react"
import { MonitorSmartphone } from "lucide-react"
import { AccessoryBar } from "@/components/AccessoryBar"
import { AGENT_PLACEHOLDER, ComposeBar, TERMINAL_PLACEHOLDER } from "@/components/ComposeBar"
import { ActionButton } from "@/components/ui/action-button"
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card"
import { ESC, TAB } from "@/lib/termkeys"
import type { PtySocket } from "@/lib/ptySocket"
import { type AttachCover } from "@/lib/attachCover"
import { Spinner } from "@/components/Spinner"
import { plainBounce } from "@/components/terminal/plainBounce"
import { type InputSurface } from "@/components/terminal/inputSurface"
import { type UploadPipeline } from "@/components/terminal/uploadPipeline"
import type { TakeoverIntent } from "@/components/terminal/channels"
import type { TerminalPartProps } from "@/components/TerminalStack"
type TerminalPaneSurfaceProps = {
  /// The part's pty id, marked on its box so the stack can find it.
  partId: string
  // True when the stack renders the take-over card, suppressing this part's own.
  cardInStack: boolean
  // True when covered by a take-over card (here or in the stack), making the host inert.
  underCard: boolean
  // True while the touch select-text mode is on, which makes the host inert too.
  selecting: boolean
  // The mode's overlay, a sibling of the host because the terminal's container
  // refuses touch selection and the callout.
  selectOverlay: ReactNode
  /// What the take-over card says the device would drive.
  cardKind: TerminalPartProps["kind"]
  // When false, the part stays full-size and invisible rather than collapsing.
  onScreen: boolean
  onPress: () => void
  kind: TerminalPartProps["kind"]
  dragActive: boolean
  setDragActive: (active: boolean) => void
  dragDepthRef: RefObject<number>
  viewerOverflow: boolean
  hostRef: RefObject<HTMLDivElement | null>
  pointerTypeRef: RefObject<string>
  containerRef: RefObject<HTMLDivElement | null>
  pickerInput: ReactNode
  cover: AttachCover
  upload: UploadPipeline
  input: InputSurface
  providerName?: string
  ptyRef: RefObject<PtySocket | null>
  takeoverIntent: TakeoverIntent
  takeoverLabel: string | null
  ownerPresent: boolean
  takeOver: () => void
}

export function TerminalPaneSurface({
  partId,
  cardInStack,
  underCard,
  selecting,
  selectOverlay,
  cardKind,
  onScreen,
  onPress,
  kind,
  dragActive,
  setDragActive,
  dragDepthRef,
  viewerOverflow,
  hostRef,
  pointerTypeRef,
  containerRef,
  pickerInput,
  cover,
  upload,
  input,
  providerName,
  ptyRef,
  takeoverIntent,
  takeoverLabel,
  ownerPresent,
  takeOver,
}: TerminalPaneSurfaceProps) {
  // Clipping lives on the inner wrapper below so the stack's overlay layer
  // can sit over this box without being clipped.
  return (
    <div
      className={
        onScreen
          ? "group relative min-h-0 w-full flex-1 bg-background"
          : "group invisible absolute inset-0 bg-background"
      }
      data-stack-part={partId}
      onPointerDownCapture={onPress}
      // Judge a drag once at depth 0; once accepted, subsequent enter/over/drop
      // events stay accepted so the drop overlay cannot be stranded open.
      onDragEnter={(event) => {
        if (dragDepthRef.current === 0 && !upload.paneAcceptsFileDrag(event)) return
        event.preventDefault()
        dragDepthRef.current += 1
        setDragActive(true)
      }}
      onDragOver={(event) => {
        if (dragDepthRef.current === 0 && !upload.paneAcceptsFileDrag(event)) return
        // Browsers refuse a drop unless dragover cancels their default navigation.
        event.preventDefault()
        event.dataTransfer.dropEffect = "copy"
      }}
      onDragLeave={() => {
        if (dragDepthRef.current === 0) return
        dragDepthRef.current -= 1
        if (dragDepthRef.current === 0) setDragActive(false)
      }}
      onDrop={(event) => {
        if (dragDepthRef.current === 0 && !upload.paneAcceptsFileDrag(event)) return
        event.preventDefault()
        dragDepthRef.current = 0
        setDragActive(false)
        void upload.runUpload(
          Array.from(event.dataTransfer.files),
          upload.activeUploadSink(),
        )
      }}
    >
      {/* Between a resize and the refit that follows it xterm keeps its previous,
          possibly larger grid; an overflow reaching a scrolling ancestor oscillates the layout. */}
      <div className="absolute inset-0 overflow-hidden">
        {dragActive ? <FileDropOverlay kind={kind} /> : null}
        {/* Padding sits on this host, not xterm's container: FitAddon measures border-box
            height including padding and would otherwise grid a clipped row. */}
        <div
          ref={hostRef}
          data-debug-box="xterm-host"
          inert={underCard || selecting}
          className={
            viewerOverflow ? "h-full w-full overflow-auto p-2" : "h-full w-full p-2"
          }
          onPointerDown={(event) => {
            pointerTypeRef.current = event.pointerType
          }}
          onContextMenu={(event) => {
            if (pointerTypeRef.current === "touch") {
              event.preventDefault()
              return
            }
            event.preventDefault()
            input.onRightClickPaste()
          }}
        >
          <div
            ref={containerRef}
            data-testid="terminal-container"
            className="h-full w-full [-webkit-touch-callout:none]"
          />
        </div>
        {selectOverlay}
        {pickerInput}
        <TerminalCover
          cover={cardInStack && cover.kind === "card" ? { kind: "none" } : cover}
          kind={cover.kind === "card" ? cardKind : kind}
          providerName={providerName}
          ptyRef={ptyRef}
          takeoverIntent={takeoverIntent}
          takeoverLabel={takeoverLabel}
          ownerPresent={ownerPresent}
          takeOver={takeOver}
        />
      </div>
    </div>
  )
}

function FileDropOverlay({ kind }: { kind: TerminalPartProps["kind"] }) {
  return (
    <div
      data-testid="file-drop-overlay"
      className="pointer-events-none absolute inset-2 z-20 flex flex-col items-center justify-center gap-1 rounded-lg border-2 border-dashed border-primary bg-background/90 p-4 text-center"
    >
      <p className="text-sm font-medium text-foreground">
        Drop to save the file and paste its path
      </p>
      <p className="text-xs text-muted-foreground">
        {kind === "agent"
          ? "It lands in this agent's upload folder, hidden from git and removed with the agent."
          : "It lands in the folder this terminal is currently in."}
      </p>
    </div>
  )
}

type TerminalCoverProps = {
  cover: AttachCover
  kind: TerminalPartProps["kind"]
  providerName?: string
  ptyRef: RefObject<PtySocket | null>
  takeoverIntent: TakeoverIntent
  takeoverLabel: string | null
  ownerPresent: boolean
  takeOver: () => void
}

export function TerminalCover(props: TerminalCoverProps) {
  switch (props.cover.kind) {
    case "none":
      return null
    case "box":
      return (
        <div className="absolute inset-0 z-20 flex items-center justify-center bg-background">
          <div className="flex items-center gap-3 rounded-lg border bg-card px-4 py-3 text-card-foreground">
            <span className="text-sm text-muted-foreground">
              {props.cover.reason === "lost"
                ? "Connection lost."
                : "Still waiting for the terminal's screen."}
            </span>
            <ActionButton
              purpose="standard"
              size="sm"
              onClick={() =>
                plainBounce(props.ptyRef.current, props.takeoverIntent)
              }
            >
              Reconnect
            </ActionButton>
          </div>
        </div>
      )
    case "spinner":
      return (
        <div className="pointer-events-none absolute inset-0 flex items-center justify-center">
          <div className="flex items-center gap-2 rounded-lg border bg-card px-4 py-3 text-card-foreground">
            <Spinner size="md" tone="primary" />
            <span className="text-sm text-muted-foreground">
              {terminalCoverText(props.cover.wording, props.kind, props.providerName)}
            </span>
          </div>
        </div>
      )
    case "card":
      return (
        <TakeoverCard
          kind={props.kind}
          takeoverLabel={props.takeoverLabel}
          ownerPresent={props.ownerPresent}
          takeOver={props.takeOver}
        />
      )
  }
}

function terminalCoverText(
  wording: "starting" | "attaching" | "reconnecting",
  kind: TerminalPartProps["kind"],
  providerName?: string,
): string {
  if (wording === "reconnecting") return "Reconnecting…"
  if (wording === "attaching") return "Attaching…"
  return kind === "agent"
    ? "Starting " + (providerName ?? "agent") + "…"
    : "Launching terminal…"
}

function TakeoverCard({
  kind,
  takeoverLabel,
  ownerPresent,
  takeOver,
}: {
  kind: TerminalPartProps["kind"]
  takeoverLabel: string | null
  ownerPresent: boolean
  takeOver: () => void
}) {
  const title = takeoverLabel
    ? "Active on " + takeoverLabel
    : ownerPresent
      ? "Active on another device"
      : "Running in the background"
  return (
    <div className="absolute inset-0 z-20 flex items-center justify-center bg-background p-4">
      <Card className="w-full max-w-sm text-center">
        <CardHeader className="items-center gap-3">
          <MonitorSmartphone className="size-8 text-muted-foreground" />
          <CardTitle>{title}</CardTitle>
          <CardDescription>
            {ownerPresent ? (
              <>
                Only one device can type at a time. Take over to drive this{" "}
                {kind === "agent" ? "agent" : "terminal"} from here.
              </>
            ) : (
              <>
                The device driving this {kind === "agent" ? "agent" : "terminal"}{" "}
                disconnected, so we kept the{" "}
                {kind === "agent" ? "agent" : "terminal"} running in the
                background to avoid losing any progress. Take over to drive it
                from here.
              </>
            )}
          </CardDescription>
        </CardHeader>
        <CardContent>
          <ActionButton purpose="primary" width="stretch" icon={MonitorSmartphone} onClick={takeOver}>
            Take over
          </ActionButton>
        </CardContent>
      </Card>
    </div>
  )
}

type TerminalInputRowsProps = {
  accessoryBarShown: boolean
  composeBarShown: boolean
  input: InputSurface
  composeInputRef: RefObject<HTMLTextAreaElement | null>
  kind: TerminalPartProps["kind"]
  /** Set while the select-text mode is on: runs before every key and send the
   * rows make, and at a press into the message box. A bare Escape from the
   * message box runs it in place of being sent, since it was pressed to stop selecting. */
  onUse?: () => void
  /** Holds the element around both rows, which lays out as if absent. */
  rowsRef?: Ref<HTMLDivElement>
}

export function TerminalInputRows({
  accessoryBarShown,
  composeBarShown,
  input,
  composeInputRef,
  kind,
  onUse,
  rowsRef,
}: TerminalInputRowsProps) {
  const used =
    <A extends unknown[], R>(run: (...args: A) => R) =>
    (...args: A): R => {
      onUse?.()
      return run(...args)
    }
  return (
    <div ref={rowsRef} className="contents">
      {accessoryBarShown ? (
        <AccessoryBar
          onEsc={used(() => input.sendSeq(ESC))}
          onTab={used(() => input.sendSeq(TAB))}
          onNewline={used(input.sendNewline)}
          onArrow={used(input.onArrow)}
          onScroll={used(input.onScroll)}
          ctrl={input.ctrl}
          alt={input.alt}
          onToggleCtrl={used(input.toggleCtrl)}
          onToggleAlt={used(input.toggleAlt)}
        />
      ) : null}
      {composeBarShown ? (
        <ComposeBar
          value={input.composeText}
          onChange={input.setComposeText}
          onSend={used(input.sendCompose)}
          onPress={onUse}
          inputRef={composeInputRef}
          onForwardKey={(seq) => {
            if (onUse && seq === ESC) onUse()
            else used(input.sendSeq)(seq)
          }}
          placeholder={
            kind === "agent" ? AGENT_PLACEHOLDER : TERMINAL_PLACEHOLDER
          }
        />
      ) : null}
    </div>
  )
}
