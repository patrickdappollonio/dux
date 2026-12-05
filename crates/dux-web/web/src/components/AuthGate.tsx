import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react"
import { createPortal } from "react-dom"

import { AuthBanners } from "@/components/AuthBanners"
import {
  BlockedPage,
  BrokenPage,
  CheckingPage,
  LoginPage,
  NotDuxPage,
  OtherDuxPage,
  StuckPage,
  UnreachablePage,
} from "@/components/LoginPage"
import { Toaster } from "@/components/ui/sonner"
import type { AuthStatus } from "@/lib/authApi"
import { assertNever } from "@/lib/assertNever"
import { useAuthPhase, type AuthPhase } from "@/lib/authGate"
import { GATE_LAYER_ATTR } from "@/lib/gateLayer"
import { PAGE_LAYER_ATTR } from "@/lib/pageLayer"

// Delay before showing the connecting screen, avoiding a flash on fast replies.
export const CHECKING_MESSAGE_DELAY_MS = 1500

function DelayedChecking() {
  const [show, setShow] = useState(false)
  useEffect(() => {
    const timer = setTimeout(() => setShow(true), CHECKING_MESSAGE_DELAY_MS)
    return () => clearTimeout(timer)
  }, [])
  return show ? <CheckingPage /> : <div className="min-h-svh bg-background" aria-busy="true" />
}

function gatePage(phase: Exclude<AuthPhase, { kind: "open" }>): ReactNode {
  switch (phase.kind) {
    case "checking":
      return <DelayedChecking />
    case "signed_out":
      return <LoginPage status={phase.status} reason={phase.reason} />
    case "blocked":
      return <BlockedPage />
    case "broken":
      return <BrokenPage detail={phase.detail} />
    case "unreachable":
      return <UnreachablePage timedOut={phase.timedOut} />
    case "stuck":
      return <StuckPage />
    case "other_dux":
      return <OtherDuxPage />
    case "not_dux":
      return <NotDuxPage />
    default:
      return assertNever(phase)
  }
}

// Bubbling events stopped at the gate layer so app document/window listeners do not fire.
const CONTAINED_EVENTS = [
  "keydown",
  "keyup",
  "keypress",
  "pointerdown",
  "pointerup",
  "mousedown",
  "mouseup",
  "click",
  "dblclick",
  "contextmenu",
  "touchstart",
  "touchend",
  "focusin",
  "focusout",
  "paste",
  "copy",
  "cut",
  "wheel",
  "compositionstart",
  "compositionupdate",
  "compositionend",
  "dragenter",
  "dragover",
  "drop",
] as const

// Attributes open app modals set to hide background elements.
const HIDING_ATTRS = ["aria-hidden", "data-base-ui-inert", "inert"]

function unhide(host: HTMLElement): void {
  for (let el: HTMLElement | null = host; el; el = el.parentElement) {
    if (el.getAttribute("aria-hidden") === "true") el.removeAttribute("aria-hidden")
    el.removeAttribute("data-base-ui-inert")
    el.removeAttribute("inert")
  }
}

// Direct body child so open app modals do not hide it or dismiss on outside press;
// attached before render so autofocus lands.
let gateHost: HTMLDivElement | null = null

function attachedGateHost(): HTMLDivElement {
  if (gateHost === null) {
    gateHost = document.createElement("div")
    gateHost.setAttribute(GATE_LAYER_ATTR, "")
  }
  if (!gateHost.isConnected) document.body.appendChild(gateHost)
  return gateHost
}

function GateLayer({ children }: { children: ReactNode }) {
  const host = attachedGateHost()
  useLayoutEffect(() => {
    // Clear hiding attributes an open app modal set earlier or adds while the gate is up.
    unhide(host)
    const observer =
      typeof MutationObserver === "undefined" ? null : new MutationObserver(() => unhide(host))
    for (let el: HTMLElement | null = host; el; el = el.parentElement) {
      observer?.observe(el, { attributes: true, attributeFilter: HIDING_ATTRS })
    }
    const contain = (e: Event) => {
      // Prevent browser default navigation when a file is dropped on the gate.
      if (e.type === "dragenter" || e.type === "dragover" || e.type === "drop") {
        e.preventDefault()
      }
      e.stopPropagation()
    }
    for (const type of CONTAINED_EVENTS) host.addEventListener(type, contain)
    return () => {
      observer?.disconnect()
      for (const type of CONTAINED_EVENTS) host.removeEventListener(type, contain)
    }
  }, [host])
  return createPortal(
    // Scrollable so landscape phones and open soft keyboards can reach the button.
    <div className="fixed inset-0 z-[200] overflow-y-auto bg-background">{children}</div>,
    host,
  )
}

// Marks app portals (dialogs, popups) outside the app root inert while active.
function useInertOutside(root: React.RefObject<HTMLDivElement | null>, active: boolean): void {
  useEffect(() => {
    if (!active) return
    const self = root.current
    const marked = new Set<Element>()
    const mark = (el: Element) => {
      if (self !== null && el.contains(self)) return
      if (el.hasAttribute(GATE_LAYER_ATTR)) return
      if (el.hasAttribute("inert")) return
      el.setAttribute("inert", "")
      marked.add(el)
    }
    for (const el of Array.from(document.body.children)) mark(el)
    const observer =
      typeof MutationObserver === "undefined"
        ? null
        : new MutationObserver((records) => {
            for (const r of records) {
              for (const n of Array.from(r.addedNodes)) if (n instanceof Element) mark(n)
            }
          })
    observer?.observe(document.body, { childList: true })
    return () => {
      observer?.disconnect()
      for (const el of marked) el.removeAttribute("inert")
    }
  }, [root, active])
}

export function AuthGate({ children }: { children: ReactNode }) {
  const phase = useAuthPhase()
  const open = phase.kind === "open"
  // Keep the app mounted after first open and freeze banner status while hidden
  // so editors, dialogs, and terminal layout survive re-sign-in without shifting.
  const [everOpen, setEverOpen] = useState(false)
  if (open && !everOpen) setEverOpen(true)
  const [lastStatus, setLastStatus] = useState<AuthStatus | null>(null)
  if (open && phase.status !== lastStatus) setLastStatus(phase.status)

  const rootRef = useRef<HTMLDivElement>(null)
  useInertOutside(rootRef, everOpen && !open)

  return (
    <div ref={rootRef}>
      {everOpen ? (
        <div
          data-testid="app-shell"
          {...{ [PAGE_LAYER_ATTR]: "" }}
          inert={!open}
          aria-hidden={open ? undefined : true}
          style={open ? undefined : { visibility: "hidden" }}
        >
          <AuthBanners status={open ? phase.status : lastStatus} />
          {children}
        </div>
      ) : null}
      {open ? null : <GateLayer>{gatePage(phase)}</GateLayer>}
      <Toaster />
    </div>
  )
}
