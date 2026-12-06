// Compile-time negative contract for `Modal` checked by `tsc -b`.
// Unimported, so none of this reaches the bundle.
import { FolderPlus } from "lucide-react"

import { Modal } from "./Modal"
import type { ModalAction } from "./types"

const act: ModalAction = { label: "Go", tone: "primary", onSelect: () => {} }
const lead = { label: "Delete…", tone: "destructive", onSelect: () => {} } as const
const common = { open: true, onClose: () => {}, title: "x" }
const search = { value: "", onChange: () => {}, label: "Search" }

export function ModalTypeContract() {
  return (
    <>
      {/* @ts-expect-error no kind */}
      <Modal {...common} />
      {/* @ts-expect-error a confirm without its safe button */}
      <Modal kind="confirm" {...common} confirm={act} />
      {/* @ts-expect-error a confirm without its action */}
      <Modal kind="confirm" {...common} cancelLabel="Cancel" />
      {/* @ts-expect-error a form without its submit */}
      <Modal kind="form" {...common} />
      {/* @ts-expect-error a caller-chosen class */}
      <Modal kind="report" {...common} className="max-h-96" />
      {/* @ts-expect-error a caller-chosen style */}
      <Modal kind="report" {...common} style={{ height: 400 }} />
      {/* @ts-expect-error a height that is not a token */}
      <Modal kind="report" {...common} height="h-96" />
      {/* @ts-expect-error a width that is not a token */}
      <Modal kind="report" {...common} size="sm:max-w-[610px]" />
      {/* @ts-expect-error a confirm takes no height: it is a short question */}
      <Modal kind="confirm" {...common} cancelLabel="Cancel" confirm={act} height="h640" />
      {/* @ts-expect-error an action without its tone */}
      <Modal kind="form" {...common} submit={{ label: "Go", onSelect: () => {} }} />
      {/* @ts-expect-error a button action with nothing to run */}
      <Modal kind="form" {...common} submit={{ label: "Go", tone: "primary" }} />
      {/* @ts-expect-error an empty row of doors */}
      <Modal kind="picker" {...common} doors={[]} />
      {/* @ts-expect-error unsaved edits without what discarding leaves as it was */}
      <Modal kind="form" {...common} submit={act} unsavedEdits={{ holder: "It has", changes: 1 }} />
      <Modal kind="report" {...common} closeAt="corner" />
      {/* @ts-expect-error a report closed from the corner has no footer Close to name */}
      <Modal kind="report" {...common} closeAt="corner" closeLabel="Done" />
      {/* @ts-expect-error only a report says where its close is */}
      <Modal kind="form" {...common} submit={act} closeAt="corner" />
      {/* @ts-expect-error only a form has edits to lose */}
      <Modal kind="report" {...common} unsavedEdits={null} />
      <Modal
        kind="picker"
        {...common}
        doors={[{ label: "Add…", icon: FolderPlus, onSelect: () => {} }]}
      />
      {/* @ts-expect-error a search field's type is the modal's */}
      <Modal kind="picker" {...common} search={{ ...search, fieldProps: { type: "search" } }} />
      {/* @ts-expect-error a search field's style is the modal's */}
      <Modal kind="picker" {...common} search={{ ...search, fieldProps: { style: {} } }} />
      {/* @ts-expect-error a search field's class is the modal's */}
      <Modal kind="picker" {...common} search={{ ...search, fieldProps: { className: "x" } }} />
      {/* @ts-expect-error a search field's element is the modal's, which focuses it */}
      <Modal kind="picker" {...common} search={{ ...search, fieldProps: { ref: null } }} />
      <Modal kind="form" {...common} submit={act} footerLeading={[{ ...lead, disabled: true }]} />
      {/* @ts-expect-error a form's leading action has no busy state */}
      <Modal kind="form" {...common} submit={act} footerLeading={[{ ...lead, busy: true }]} />
      {/* @ts-expect-error a form's leading action is a button, never a link */}
      <Modal kind="form" {...common} submit={act} footerLeading={[{ ...lead, href: "https://example.com" }]} />
      {/* @ts-expect-error only a form's leading action is unavailable without a reason */}
      <Modal kind="form" {...common} submit={{ ...act, disabled: true }} />
    </>
  )
}
