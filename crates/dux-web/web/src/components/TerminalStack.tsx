import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
  type RefObject,
} from "react"
import { createPortal } from "react-dom"
import { outsideGate } from "@/lib/gateLayer"
import { inactiveCursorStyle } from "@/lib/composebar"
import { stackTypingTarget } from "@/lib/layoutModel"
import { slotTabEndedInView } from "@/lib/agentTabs"
import {
  getSnapshot,
  noteTheaterOwnershipLost,
  rowDriverLabel,
  settleSlotTabExit,
} from "@/lib/store"
import type { TerminalOwnerRef } from "@/lib/store"
import { theaterOwnershipStep, theaterOwnershipWatchStart } from "@/lib/theater"
import { attachCover, coverOwnsThePane } from "@/lib/attachCover"
import { replayWaitMs } from "@/lib/connectionTiming"
import { createVisibleClock, type VisibleClock } from "@/lib/visibleClock"
import { useTerminalLiveSettings } from "@/components/terminal/liveValues"
import { useTerminalLifecycle } from "@/components/terminal/useTerminalLifecycle"
import { useTerminalRelayout } from "@/components/terminal/useTerminalRelayout"
import { useTerminalOwnership } from "@/components/terminal/ownership"
import { useViewerGrid } from "@/components/terminal/viewerGrid"
import { REPLAY_WAIT_POLL_MS } from "@/components/terminal/constants"
import { suspendTerminalTabStop } from "@/components/terminal/inputWiring"
import type { OutputHold } from "@/components/terminal/attachReplay"
import { useSelectTextMode } from "@/components/terminal/useSelectTextMode"
import { SelectTextOverlay } from "@/components/terminal/SelectTextOverlay"
import { hasTouchPoints, registerPaneSelectMode } from "@/lib/paneSelectMode"
import { useIsCoarsePointer } from "@/hooks/use-coarse-pointer"
import {
  type PaneDriver,
  paneCoverFor,
  registerPaneCover,
  registerRowClaim,
  rowClaimSpent,
  rowKeyOfPart,
  useAnyPaneCoverOwned,
  usePaneCoverOwned,
  useRowWatch,
} from "@/lib/paneCover"
import { PaneOverlayLayer, type PartBounds } from "@/components/PaneOverlayLayer"
import { registerPaneMacroTarget } from "@/lib/paneMacroTarget"
import { registerPaneInputGroup } from "@/lib/paneInputGroup"
import {
  focusTypingSurfaceIn,
  hiddenUnderModal,
  nextTypingFocus,
  typingFocusAllowed,
  useInputSurface,
} from "@/components/terminal/inputSurface"
import { useUploadPipeline } from "@/components/terminal/uploadPipeline"
import {
  TerminalCover,
  TerminalInputRows,
  TerminalPaneSurface,
} from "@/components/terminal/partPieces"
import {
  terminalInputLayout,
  useHandoffGrace,
  useLatched,
  useTerminalPaneSetup,
} from "@/components/terminal/partSetup"

/// One part of a stack: one live terminal, with its own socket, ownership,
/// upload sink, paste handling and IME guard.
export type TerminalPartProps = (
  // The streamed target. `id` is the focused tab id for an agent and the terminal
  // id for a terminal.
  | { kind: "agent"; id: string; sessionId: string }
  | { kind: "terminal"; id: string; owner: TerminalOwnerRef }
) & {
  /// Absent means on screen. An off-screen part stays mounted for its grid and
  /// does not make the first claim of a row.
  onScreen?: boolean
}

type StackContextValue = {
  typingTarget: string | null
  chooseTypingTarget: (ptyId: string) => void
  inputArea: HTMLElement | null
  coverArea: HTMLElement | null
  /// True while any part of the row has a server-reported take-over card,
  /// suppressing input in all parts.
  rowWatched: boolean
  /// The part that paints the row's card into the cover area, or null.
  cardPainter: string | null
  noteClaim: (ptyId: string) => void
}

const StackContext = createContext<StackContextValue | null>(null)

/// A stack part with its layout slot. `slot` keys the component so a part keeps
/// its connection when a sibling mounts or unmounts.
export type StackPartSpec = TerminalPartProps & {
  slot?: string
  /** Changing it replaces the part's component, as a reconnect asks for. */
  instance?: string
}

/// Lays the rendered parts out, by slot, inside the stack's box. Given the
/// part typing goes to, so a layout can mark the other one.
export type StackArrange = (
  parts: Readonly<Record<string, ReactNode>>,
  typingTarget: string | null,
) => ReactNode

/// Renders one or more terminal parts as a unit sharing a typing target, one
/// input area, and one overlay layer, while each part owns its own connection.
export function TerminalStack({
  parts,
  overlay,
  arrange,
  typingTarget: chosenByCaller,
  onChooseTypingTarget,
  cardOverStack = false,
  cardTopPx = 0,
}: {
  parts: StackPartSpec[]
  overlay?: ReactNode
  arrange?: StackArrange
  typingTarget?: string | null
  onChooseTypingTarget?: (ptyId: string) => void
  /** The take-over card covers the whole stack even with one part, because the
   * caller lays out more around that part than the part's own box. */
  cardOverStack?: boolean
  /** How far below the stack's top edge the card starts, leaving what the
   * caller draws above it uncovered. */
  cardTopPx?: number
}) {
  const [chosenHere, setChosenHere] = useState<string | null>(null)
  const controlled = onChooseTypingTarget !== undefined
  const chosen = controlled ? (chosenByCaller ?? null) : chosenHere
  const chooseTypingTarget = controlled ? onChooseTypingTarget : setChosenHere
  const typingTarget = stackTypingTarget(parts, chosen)
  // Held in state so the parts re-render once it exists and can portal their
  // input rows into it.
  const [inputArea, setInputArea] = useState<HTMLElement | null>(null)
  const [coverArea, setCoverArea] = useState<HTMLElement | null>(null)
  // Every part of a stack is a part of one row.
  const row = parts.length === 0 ? null : rowKeyOfPart(parts[0])
  const { watched: rowWatched } = useRowWatch(row)
  // Fall back to any part that heard the card so a target whose socket failed
  // or has not heard the server yet cannot uncover the row.
  const cardPainter = !rowWatched
    ? null
    : typingTarget !== null && paneCoverFor(typingTarget)?.cardHeard === true
      ? typingTarget
      : (parts.find((part) => paneCoverFor(part.id)?.cardHeard === true)?.id ?? null)
  // Bridges the gap after pressing Take over until sibling parts hear the
  // server's answer; retired once answered, refused, or lost.
  const claimRef = useRef<{ row: string; retire: () => void } | null>(null)
  const noteClaim = useCallback(
    (ptyId: string) => {
      if (row === null) return
      claimRef.current?.retire()
      claimRef.current = { row, retire: registerRowClaim(row, ptyId) }
    },
    [row],
  )
  // Every render, since any pane's verdict re-renders the stack.
  useEffect(() => {
    const claim = claimRef.current
    if (claim !== null && rowClaimSpent(claim.row)) {
      claim.retire()
      claimRef.current = null
    }
  })
  useEffect(() => () => claimRef.current?.retire(), [])
  const context = useMemo<StackContextValue>(
    () => ({
      typingTarget,
      chooseTypingTarget,
      inputArea,
      coverArea,
      rowWatched,
      cardPainter,
      noteClaim,
    }),
    [typingTarget, chooseTypingTarget, inputArea, coverArea, rowWatched, cardPainter, noteClaim],
  )
  const layerWithheld = usePaneCoverOwned(typingTarget) || rowWatched
  // When another part is covered, shrink the overlay layer to the typing target
  // so a floating pill does not sit over a covered terminal.
  const otherCovered = useAnyPaneCoverOwned(
    parts.map((part) => part.id).filter((id) => id !== typingTarget),
  )
  const boxRef = useRef<HTMLDivElement | null>(null)
  const bounds = usePartBounds(boxRef, otherCovered ? typingTarget : null)
  const rendered: Record<string, ReactNode> = {}
  parts.forEach((part, index) => {
    const { slot, instance, ...props } = part
    const key = slot ?? String(index)
    // Keyed by slot, not pty id, so switching tabs keeps the mounted component.
    rendered[key] = <TerminalPart key={`${key}:${instance ?? ""}`} {...props} />
  })
  return (
    <StackContext.Provider value={context}>
      <div data-debug-box="stack" className="flex h-full w-full flex-col bg-background">
        <div
          ref={boxRef}
          data-debug-box="stack-terminal-area"
          className="relative flex min-h-0 w-full flex-1 flex-col"
        >
          {arrange ? arrange(rendered, typingTarget) : Object.values(rendered)}
          {/* Portal host for the single row-wide take-over card over all parts. */}
          {parts.length > 1 || cardOverStack ? (
            <div
              ref={setCoverArea}
              data-testid="stack-cover-area"
              className="pointer-events-none absolute inset-0 z-20 empty:hidden *:pointer-events-auto"
              style={cardTopPx > 0 ? { top: cardTopPx } : undefined}
            />
          ) : null}
          {layerWithheld || overlay == null ? null : (
            <PaneOverlayLayer bounds={bounds}>{overlay}</PaneOverlayLayer>
          )}
        </div>
        <div ref={setInputArea} data-testid="stack-input-area" className="contents" />
      </div>
    </StackContext.Provider>
  )
}

function usePartBounds(
  boxRef: RefObject<HTMLDivElement | null>,
  partId: string | null,
): PartBounds | null {
  const [bounds, setBounds] = useState<PartBounds | null>(null)
  useLayoutEffect(() => {
    const box = boxRef.current
    const part =
      partId === null || box === null
        ? null
        : (Array.from(box.querySelectorAll<HTMLElement>("[data-stack-part]")).find(
            (el) => el.dataset.stackPart === partId,
          ) ?? null)
    if (box === null || part === null) {
      setBounds(null)
      return
    }
    const measure = () => {
      const outer = box.getBoundingClientRect()
      const inner = part.getBoundingClientRect()
      setBounds((prev) => {
        const next = {
          top: inner.top - outer.top,
          left: inner.left - outer.left,
          width: inner.width,
          height: inner.height,
        }
        return prev !== null &&
          prev.top === next.top &&
          prev.left === next.left &&
          prev.width === next.width &&
          prev.height === next.height
          ? prev
          : next
      })
    }
    measure()
    if (typeof ResizeObserver === "undefined") return
    const observer = new ResizeObserver(measure)
    observer.observe(box)
    observer.observe(part)
    return () => observer.disconnect()
  }, [boxRef, partId])
  return partId === null ? null : bounds
}

function TerminalPart(props: TerminalPartProps) {
  const { kind, id } = props
  const stack = useContext(StackContext)
  const isTypingTarget = stack === null || stack.typingTarget === id
  const onScreen = props.onScreen !== false
  const rowWatched = stack?.rowWatched ?? false
  const row = rowKeyOfPart(props)
  // The card speaks of what the device would drive: an agent's own terminal is
  // part of the agent's row, so its card is about the agent.
  const cardKind: TerminalPartProps["kind"] =
    props.kind === "terminal" && props.owner.kind !== "session" ? "terminal" : "agent"
  const driverPart =
    props.kind === "agent"
      ? { sessionId: props.sessionId }
      : props.owner.kind === "session"
        ? { sessionId: props.owner.sessionId }
        : { terminalId: id }
  const {
    hostRef,
    containerRef,
    termRef,
    ptyRef,
    phoneDevice,
    pickerInput,
    openFilePicker,
    dragActive,
    setDragActive,
    dragDepthRef,
    offline,
    conn,
    terminalFontFamilySetting,
    terminalFontSizeSetting,
    fileDropEnabled,
    composeMode,
    composeBarEnabled,
    keysApply,
    accessoryBarVisible,
    session,
    hasOutput,
    providerName,
    spineInputOwner,
    composeInputRef,
    viewerOverflow,
    setViewerOverflow,
    liveSettingsFor,
    isSessionSlotTab,
    lastRunFailed,
  } = useTerminalPaneSetup(props)

  // True while the PTY socket is retrying, or while a take-over bounces it.
  // Declared above the ownership machine, which raises it on a deliberate bounce.
  const [reconnecting, setReconnecting] = useState(false)

  // The cover comes down only when the replay for the CURRENT epoch has been
  // parsed, never merely because the socket opened. `null` means no open yet.
  const [attachEpoch, setAttachEpoch] = useState<number | null>(null)
  const [appliedEpoch, setAppliedEpoch] = useState<number | null>(null)
  const replayApplied = attachEpoch !== null && appliedEpoch === attachEpoch

  // The replay wait counts accumulated VISIBLE time (`lib/visibleClock.ts`): a
  // wall clock expires while the tab sits hidden. Reset on every attach epoch.
  const replayClockRef = useRef<VisibleClock | null>(null)
  if (replayClockRef.current === null) {
    replayClockRef.current = createVisibleClock()
  }
  const [replayWaitExpired, setReplayWaitExpired] = useState(false)
  useEffect(() => {
    const clock = replayClockRef.current
    return () => clock?.dispose()
  }, [])
  // Polled rather than timed: visible time is what is being waited on, and a
  // `setTimeout` cannot measure it. Runs only while a cover has no screen behind it.
  useEffect(() => {
    // The flag is cleared by `noteAttachEpoch`, where a new wait begins: clearing
    // it here would be a setState in an effect body and a cascading render.
    if (replayApplied) return
    const waitMs = replayWaitMs()
    // A configured zero disables the wait entirely: the cover stays up
    // indefinitely rather than ever offering the box.
    if (waitMs <= 0) return
    const check = () => {
      const elapsed = replayClockRef.current?.elapsedMs() ?? 0
      if (elapsed >= waitMs) setReplayWaitExpired(true)
    }
    check()
    const timer = setInterval(check, REPLAY_WAIT_POLL_MS)
    return () => clearInterval(timer)
  }, [replayApplied, attachEpoch])

  const {
    isOwner,
    ownership,
    connId,
    takeoverIntent,
    seedFromConnected,
    takeoverLabel,
    ownerPresent,
    connectionLost,
    notePtyConn,
    handshakeSeen,
    ownershipKnown,
    rowConfirmed,
    readRowConfirmed,
    hearingServer,
    takeOver,
  } = useTerminalOwnership({
    id,
    row,
    kind,
    conn,
    // Who the spine says drives this pty: the only thing that can correct a device
    // name kept across an events-socket outage, for a terminal as well as a tab.
    spineInputOwner,
    ptyRef,
    setReconnecting,
  })

  const composeSurfaceLive = composeBarEnabled && isOwner && isTypingTarget
  // This page drove the row when its socket lost the server: the input rows and
  // draft stay for the outage, and every write still reads the pending verdict.
  const awaitingServer =
    !connectionLost && !ownershipKnown && handshakeSeen && !hearingServer
  const holdsInput = isOwner || awaitingServer
  const live = useTerminalLiveSettings(
    liveSettingsFor(composeSurfaceLive, onScreen),
  )

  const focusTypingSurface = () =>
    focusTypingSurfaceIn({ live, composeInputRef, termRef })

  // Leave theater only on a confirmed ownership loss; a pending verdict is not a loss.
  const ownerWatchRef = useRef(theaterOwnershipWatchStart)
  useEffect(() => {
    const step = theaterOwnershipStep(ownerWatchRef.current, {
      handshakeSeen: handshakeSeen && ownershipKnown,
      isOwner,
    })
    ownerWatchRef.current = step.state
    if (step.lost) noteTheaterOwnershipLost(kind, id)
  }, [handshakeSeen, ownershipKnown, isOwner, kind, id])

  const viewerGrid = useViewerGrid({
    ptyRef,
    ownership,
    takeoverIntent,
    setReconnecting,
  })
  // Watchers and unconfirmed off-screen parts render at the PTY's grid without
  // resizing until this page is confirmed as the row's driver.
  const faithfulWatcher = !isOwner || (!onScreen && !rowConfirmed)
  // Primitives so the relayout effect depends on dimensions, not object identity.
  const remoteRows = viewerGrid.remoteGrid?.rows ?? 0
  const remoteCols = viewerGrid.remoteGrid?.cols ?? 0
  // The mount-scoped port onto the coordinator's grid adoption: a viewer re-grid
  // is a coordinator act, never a side effect of a font change.
  const viewerRegridRef = useRef<(() => void) | null>(null)
  // The same idiom for the owner's side: the relayout's font refit is a
  // coordinator act too, so it goes through this rather than the fit addon.
  const ownerRefitRef = useRef<(() => void) | null>(null)

  const input = useInputSurface({
    live,
    composeInputRef,
    termRef,
    ptyRef,
    ownership,
    awaitingServer,
    // The pane's own target id keys the draft in the store, so each agent tab
    // and each terminal keeps its own unsent message across a remount.
    targetId: props.id,
  })

  // Leaves the select-text mode (a no-op when it is off), for input that is
  // sent from outside the input rows; set once the mode's hook has run.
  const leaveSelectRef = useRef<() => void>(() => {})
  const upload = useUploadPipeline({
    id,
    row,
    kind,
    live,
    ownership,
    connId,
    termRef,
    ptyRef,
    composeInputRef,
    insertComposeText: input.insertComposeText,
    openFilePicker,
    isOwner,
    phoneDevice,
    fileDropEnabled,
    rowSubject: cardKind,
    rowDriver: () => rowDriverLabel(getSnapshot(), driverPart),
    beforeTerminalPaste: () => leaveSelectRef.current(),
  })

  const viewerRelayoutRef = useTerminalRelayout({
    hostRef,
    containerRef,
    termRef,
    viewerRegridRef,
    ownerRefitRef,
    setViewerOverflow,
    fontFamilySetting: terminalFontFamilySetting,
    fontSizeSetting: terminalFontSizeSetting,
    faithfulWatcher,
    remoteRows,
    remoteCols,
  })

  // Clear any active drop overlay immediately when file-drop availability toggles.
  const [dropEnabledSeen, setDropEnabledSeen] = useState(fileDropEnabled)
  if (dropEnabledSeen !== fileDropEnabled) {
    setDropEnabledSeen(fileDropEnabled)
    setDragActive(false)
  }
  // The depth counter means nothing outside an active drag, so it is pinned to
  // zero; in an effect, because a ref must not be written during render.
  useEffect(() => {
    if (!dragActive) dragDepthRef.current = 0
  }, [dragActive, dragDepthRef])
  // The typing surface changes mid-session, and xterm options are mutable in
  // place (installed 6.0.0: only `cols` and `rows` are read-only).
  useEffect(() => {
    const term = termRef.current
    if (!term) return
    term.options.cursorInactiveStyle = inactiveCursorStyle(composeSurfaceLive)
  }, [composeSurfaceLive, termRef])
  // Tracks the attention-grace hidden -> visible transition (see
  // `visibleSinceAfterTransition` in viewedPing.ts). `undefined` means none seen.
  const visibleSinceRef = useRef<number | undefined>(undefined)
  const prevVisibleRef = useRef<boolean | undefined>(undefined)

  // Android Chrome fires `contextmenu` on a touch long-press, which is the
  // selection gesture, so right-click paste is gated on a mouse or pen press.
  const pointerTypeRef = useRef("")

  // Moving focus mid-composition destroys half-typed CJK text, so every automatic
  // focus move is gated on this. At the document: either textarea may hold it.
  const composingRef = useRef(false)
  // Which attach the pane has already moved the keyboard for, as
  // `kind:id:composeBarEnabled`. Null when this pane does not own the pty.
  const focusedForRef = useRef<string | null>(null)
  // Bumped when a composition ends, so an automatic focus move it blocked is
  // retried rather than dropped.
  const [compositionEnded, setCompositionEnded] = useState(0)
  useEffect(() => {
    // Composition on the sign-in gate's page is not this pane's: the app stays
    // mounted under it, and these listeners see the gate's events first.
    const start = outsideGate(() => {
      composingRef.current = true
    })
    const end = outsideGate(() => {
      composingRef.current = false
      setCompositionEnded((n) => n + 1)
    })
    document.addEventListener("compositionstart", start, true)
    document.addEventListener("compositionend", end, true)
    return () => {
      document.removeEventListener("compositionstart", start, true)
      document.removeEventListener("compositionend", end, true)
    }
  }, [])

  const { topInputGates } = terminalInputLayout({
    isOwner,
    composeMode,
    keysApply,
    accessoryBarVisible,
    composeBarEnabled,
  })
  const { accessoryBarShown, composeBarShown: composeBarShownHere } = terminalInputLayout({
    isOwner: holdsInput,
    composeMode,
    keysApply,
    accessoryBarVisible,
    composeBarEnabled,
  })

  const everReady = useLatched(hasOutput)
  const onScreenChangeRef = useRef<((onScreen: boolean) => void) | null>(null)
  const outputHoldRef = useRef<OutputHold | null>(null)
  const hasTouch = useIsCoarsePointer() || hasTouchPoints()
  useTerminalLifecycle(props, {
    hostRef,
    containerRef,
    termRef,
    ptyRef,
    composeInputRef,
    pointerTypeRef,
    visibleSinceRef,
    prevVisibleRef,
    takeoverIntent,
    viewerRegridRef,
    ownerRefitRef,
    viewerRelayoutRef,
    live,
    mods: input.mods,
    ownership,
    connId,
    seedOwnershipFromConnected: seedFromConnected,
    noteRemotePtyGrid: viewerGrid.noteRemoteGrid,
    noteLocalGrid: viewerGrid.noteLocalGrid,
    noteSocketOpen: viewerGrid.noteSocketOpen,
    noteAttachEpoch: (epoch) => {
      setAttachEpoch(epoch)
      setReplayWaitExpired(false)
    },
    noteReplayApplied: (epoch) => setAppliedEpoch(epoch),
    notePtyConn,
    focusTypingSurface,
    onClipboardPaste: (e) => upload.onClipboardPaste(e),
    armForcedTextPaste: () => upload.armForcedTextPaste(),
    setReconnecting,
    resetReplayWait: () => replayClockRef.current?.reset(),
    isOwnerRendered: isOwner,
    readRowConfirmed,
    onScreenChangeRef,
    outputHoldRef,
  })

  // Coming on screen and going off it, after mount: the socket opened naming
  // the visibility it had then (`ptySocket.ts`), so only a change is news.
  const onScreenSeenRef = useRef(onScreen)
  useEffect(() => {
    if (onScreenSeenRef.current === onScreen) return
    onScreenSeenRef.current = onScreen
    onScreenChangeRef.current?.(onScreen)
  }, [onScreen])

  useEffect(() => {
    const decision = nextTypingFocus({
      // Only the typing target's part moves focus by itself, so a second part
      // finishing its replay later never pulls focus off the part chosen.
      allowed:
        isTypingTarget &&
        !rowWatched &&
        typingFocusAllowed({
          isOwner,
          ownershipConfirmed: handshakeSeen,
          replayApplied,
          composing: composingRef.current,
        }),
      // The row's card coming down is a way back to typing like any other, so
      // the attach it covered is owed its move again.
      isOwner: isOwner && !rowWatched,
      attach: `${kind}:${id}:${composeBarEnabled}`,
      focusedFor: focusedForRef.current,
    })
    focusedForRef.current = decision.focusedFor
    if (!decision.focus) return
    // Under a modal the move is spent rather than made: the keyboard belongs to
    // the dialog, and closing it later is no new attach to focus for.
    if (hiddenUnderModal(containerRef.current)) return
    focusTypingSurface()
    // `focusTypingSurface` reads only refs, so listing it would re-focus on every
    // commit; `compositionEnded` is listed so a deferred move is retried.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [
    isOwner,
    isTypingTarget,
    rowWatched,
    composeBarEnabled,
    handshakeSeen,
    replayApplied,
    compositionEnded,
    kind,
    id,
    composeInputRef,
    termRef,
    containerRef,
  ])
  // The compose box sits outside the terminal container's paste listener and
  // mounts one commit after `inputArea` exists, so `inputArea` is a dep too.
  const inputArea = stack?.inputArea ?? null
  const coverArea = stack?.coverArea ?? null
  useEffect(() => {
    if (!composeSurfaceLive) return
    const el = composeInputRef.current
    if (el === null) return
    const handler = (e: ClipboardEvent) => upload.onClipboardPaste(e)
    el.addEventListener("paste", handler)
    return () => el.removeEventListener("paste", handler)
    // `onClipboardPaste` reads refs and the live bootstrap at call time, so
    // re-registering on every identity change would buy nothing.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [composeSurfaceLive, inputArea])

  // Destructured into primitives for effect deps: `topInputGates` is rebuilt each render.
  const {
    surfaceSwitch: topSurfaceSwitch,
    keysToggle: topKeysToggle,
    composeSurface: topComposeSurface,
  } = topInputGates
  const inputGroupOffered = isOwner && !rowWatched
  useEffect(() => {
    if (!inputGroupOffered) return
    return registerPaneInputGroup(id, {
      surfaceSwitch: topSurfaceSwitch,
      keysToggle: topKeysToggle,
      composeSurface: topComposeSurface,
    })
  }, [id, inputGroupOffered, topSurfaceSwitch, topKeysToggle, topComposeSurface])

  const sessionStatus = session?.status
  const agentSessionId = props.kind === "agent" ? props.sessionId : null
  useEffect(() => {
    if (
      agentSessionId !== null &&
      slotTabEndedInView(isSessionSlotTab, everReady, sessionStatus, lastRunFailed)
    ) {
      settleSlotTabExit(agentSessionId, id)
    }
  }, [agentSessionId, id, isSessionSlotTab, everReady, sessionStatus, lastRunFailed])

  const handoffGrace = useHandoffGrace(connectionLost)
  const cover = attachCover({
    socket: connectionLost ? "failed" : reconnecting ? "connecting" : "open",
    replayApplied,
    everReady,
    offline,
    waitExpired: replayWaitExpired,
    isOwner,
    verdictPending: !ownershipKnown,
    firstAttach: appliedEpoch === null,
    handoffGrace,
  })

  const coverOwnsPane = coverOwnsThePane(cover)
  // A cut-off socket maps to `"reconnecting"` whether ownership was confirmed
  // or unsettled mid-outage, since another device may have taken the row.
  const driver: PaneDriver = connectionLost
    ? null
    : !ownershipKnown
      ? handshakeSeen && !hearingServer
        ? "reconnecting"
        : "pending"
      : isOwner
        ? hearingServer
          ? "this"
          : "reconnecting"
        : ownerPresent
          ? "other"
          : "nobody"
  // Layout effect so the pane cover verdict is published before first paint.
  useLayoutEffect(
    () => registerPaneCover(id, cover.kind, { row, driver, device: takeoverLabel }),
    [id, cover.kind, row, driver, takeoverLabel],
  )

  const takeoverCard = cover.kind === "card" || rowWatched

  const selectOffered = onScreen && cover.kind === "none" && !rowWatched
  const inputRowsRef = useRef<HTMLDivElement | null>(null)
  const selectInputRows = useCallback(() => inputRowsRef.current, [])
  // On a device with touch, focus on the terminal would raise the soft keyboard.
  const selectReturnFocus = useMemo(
    () => (hasTouch ? undefined : () => focusTypingSurfaceIn({ live, composeInputRef, termRef })),
    [hasTouch, live, composeInputRef, termRef],
  )
  const selectText = useSelectTextMode({
    id,
    offered: selectOffered,
    termRef,
    hostRef,
    outputHoldRef,
    inputRows: selectInputRows,
    returnFocus: selectReturnFocus,
  })
  const {
    active: selecting,
    enter: enterSelect,
    pressCopy: pressCopySelect,
    copy: copySelect,
    done: doneSelect,
    stop: stopSelect,
  } = selectText
  useLayoutEffect(() => {
    leaveSelectRef.current = stopSelect
  }, [stopSelect])
  // The header's Copy and Done and its menu act on the typing target, so the
  // mode lives only there: entering from another anchor (the row's menu) makes
  // this part the typing target, and a press that makes another part the
  // typing target ends it, as switching tabs does.
  // A ref, because a caller may pass a new chooser on every render.
  const chooseTypingTargetRef = useRef(stack?.chooseTypingTarget)
  useLayoutEffect(() => {
    chooseTypingTargetRef.current = stack?.chooseTypingTarget
  })
  const enterSelectHere = useCallback(() => {
    chooseTypingTargetRef.current?.(id)
    enterSelect()
  }, [id, enterSelect])
  const wasTypingTargetRef = useRef(isTypingTarget)
  useLayoutEffect(() => {
    if (wasTypingTargetRef.current && !isTypingTarget) stopSelect()
    wasTypingTargetRef.current = isTypingTarget
  }, [isTypingTarget, stopSelect])
  // Layout effect so the menu and the cluster never paint a mode the pane has left.
  useLayoutEffect(() => {
    if (!selectOffered) return
    return registerPaneSelectMode(id, {
      active: selecting,
      enter: enterSelectHere,
      pressCopy: pressCopySelect,
      copy: copySelect,
      done: doneSelect,
    })
  }, [id, selectOffered, selecting, enterSelectHere, pressCopySelect, copySelect, doneSelect])

  // Suspend xterm's tab stop while the compose box or a full-pane cover is up,
  // or Shift-Tab bounces back and Tab is trapped in the hidden textarea.
  const tabStopSuspended = composeSurfaceLive || coverOwnsPane || rowWatched
  useEffect(() => {
    if (!tabStopSuspended) return
    return suspendTerminalTabStop(termRef.current?.textarea)
  }, [tabStopSuspended, termRef])
  // Blur xterm if it already held focus when the card appeared so it stops trapping Tab.
  useEffect(() => {
    if (!takeoverCard) return
    const textarea = termRef.current?.textarea
    if (textarea && document.activeElement === textarea) textarea.blur()
  }, [takeoverCard, termRef])
  const composeSinkLive = composeBarEnabled && isOwner
  // Layout effect so macro controls do not paint enabled over a card for a frame.
  useLayoutEffect(
    () =>
      registerPaneMacroTarget(id, {
        takeoverCard,
        send: isOwner
          ? (bytes) => {
              leaveSelectRef.current()
              return ptyRef.current?.sendInput(bytes) ?? false
            }
          : null,
        compose: composeSinkLive
          ? {
              insert: input.insertComposeText,
              target: () => composeInputRef.current,
            }
          : null,
        // Resolved at call time, so a compose bar coming or going needs no
        // republish.
        typingSurface: () =>
          live.current.composeActive && composeInputRef.current
            ? composeInputRef.current
            : (termRef.current?.textarea ?? null),
      }),
    // `insertComposeText` reads only refs and the stable setter, so listing it
    // would republish on every keystroke.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [id, takeoverCard, isOwner, composeSinkLive],
  )

  const surface = (
    <TerminalPaneSurface
      partId={id}
      // The stack paints the row's card; the card of a part whose socket is
      // lost is not the server's word, so it stays this part's own.
      cardInStack={coverArea !== null && (rowWatched || !connectionLost)}
      underCard={takeoverCard}
      selecting={selecting}
      selectOverlay={
        selectText.snapshot === null ? null : (
          <SelectTextOverlay
            snapshot={selectText.snapshot}
            rootRef={selectText.rootRef}
            onCopy={selectText.onCopy}
            onDragStart={selectText.onDragStart}
            onMouseDown={selectText.onMouseDown}
          />
        )
      }
      cardKind={cardKind}
      onScreen={onScreen}
      onPress={() => stack?.chooseTypingTarget(id)}
      kind={kind}
      dragActive={dragActive}
      setDragActive={setDragActive}
      dragDepthRef={dragDepthRef}
      viewerOverflow={viewerOverflow}
      hostRef={hostRef}
      pointerTypeRef={pointerTypeRef}
      containerRef={containerRef}
      pickerInput={pickerInput}
      cover={cover}
      upload={upload}
      input={input}
      providerName={providerName}
      ptyRef={ptyRef}
      takeoverIntent={takeoverIntent}
      takeoverLabel={takeoverLabel}
      ownerPresent={ownerPresent}
      takeOver={takeOver}
    />
  )

  const rows =
    isTypingTarget && holdsInput && !rowWatched ? (
      <TerminalInputRows
        accessoryBarShown={accessoryBarShown}
        composeBarShown={composeBarShownHere}
        input={input}
        composeInputRef={composeInputRef}
        kind={kind}
        // Output is paused while selecting, so a key or a send would look dead.
        onUse={selecting ? stopSelect : undefined}
        rowsRef={inputRowsRef}
      />
    ) : null
  const area = stack?.inputArea ?? null
  const stackCard =
    coverArea !== null && stack?.cardPainter === id && cover.kind === "card"
      ? createPortal(
          <TerminalCover
            cover={cover}
            kind={cardKind}
            providerName={providerName}
            ptyRef={ptyRef}
            takeoverIntent={takeoverIntent}
            takeoverLabel={takeoverLabel}
            ownerPresent={ownerPresent}
            takeOver={() => {
              stack.noteClaim(id)
              takeOver()
            }}
          />,
          coverArea,
        )
      : null
  return (
    <>
      {surface}
      {stackCard}
      {rows === null ? null : area === null ? (stack === null ? rows : null) : createPortal(rows, area)}
    </>
  )
}

