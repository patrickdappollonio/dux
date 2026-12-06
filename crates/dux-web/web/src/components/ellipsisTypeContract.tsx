// Compile-time negative contract for `EllipsisMenuTrigger`, checked by `tsc -b`.
// Unimported, so it stays out of the bundle.
import { EllipsisMenuTrigger } from "./EllipsisMenuTrigger"

export function EllipsisTypeContract() {
  return (
    <>
      <EllipsisMenuTrigger placement="row" reveal="hover" fit="slim" aria-label="Row" />
      <EllipsisMenuTrigger placement="header" phoneOnly aria-label="Header" />
      <EllipsisMenuTrigger placement="tab-pill" reveal="hover-or-focus" aria-label="Pill" />
      {/* @ts-expect-error a pill's box is its own, compact or not */}
      <EllipsisMenuTrigger placement="tab-pill" fit="compact" aria-label="Pill" />
      {/* @ts-expect-error a pill's box is its own, slim or not */}
      <EllipsisMenuTrigger placement="tab-pill" fit="slim" aria-label="Pill" />
      {/* @ts-expect-error a pill is not left out of the computer layout */}
      <EllipsisMenuTrigger placement="tab-pill" phoneOnly aria-label="Pill" />
      {/* @ts-expect-error a row's fits are alternatives, never two at once */}
      <EllipsisMenuTrigger placement="row" fit={["slim", "compact"]} aria-label="Row" />
      {/* @ts-expect-error a header's box is one, and its neighbours share it; no fit is a header's */}
      <EllipsisMenuTrigger placement="header" fit="compact" aria-label="Header" />
      {/* @ts-expect-error no fit is a header's, slim and compact being a row's */}
      <EllipsisMenuTrigger placement="header" fit="slim" aria-label="Header" />
      {/* @ts-expect-error a row is never left out of the computer layout */}
      <EllipsisMenuTrigger placement="row" phoneOnly aria-label="Row" />
      {/* @ts-expect-error only a row or a pill sits in a reveal wrapper */}
      <EllipsisMenuTrigger placement="header" reveal="hover" aria-label="Header" />
      {/* @ts-expect-error a toolbar button has no reveal */}
      <EllipsisMenuTrigger placement="toolbar" reveal="hover-or-focus" aria-label="Tools" />
      {/* @ts-expect-error a banner's control has no reveal */}
      <EllipsisMenuTrigger placement="banner" reveal="hover" aria-label="Banner" />
      {/* @ts-expect-error the floating pill's box never changes */}
      <EllipsisMenuTrigger placement="floating" fit="compact" aria-label="Floating" />
      {/* @ts-expect-error a caller-chosen class */}
      <EllipsisMenuTrigger placement="row" className="size-20" aria-label="Row" />
      {/* @ts-expect-error a caller-chosen style */}
      <EllipsisMenuTrigger placement="row" style={{ width: 80 }} aria-label="Row" />
    </>
  )
}
