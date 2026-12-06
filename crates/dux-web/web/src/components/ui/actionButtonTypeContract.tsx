// Compile-time type contract for ActionButton, SplitButton, IconButtonGroup and
// the shared buttons built on them, verified by `tsc -b` (unimported so
// excluded from the bundle).
import { BookOpen, Plus, X } from "lucide-react"

import { StartAgentButton } from "@/components/StartAgentButton"

import { ActionButton } from "./action-button"
import { IconButtonGroup } from "./icon-button-group"
import { SplitButton } from "./split-button"

export function ActionButtonTypeContract() {
  return (
    <>
      <ActionButton purpose="standard" icon={Plus}>Add</ActionButton>
      <ActionButton purpose="quiet" quietIn="toolbar" icon={X}>Close</ActionButton>
      <ActionButton purpose="quiet" icon={X} iconOnly>Close</ActionButton>
      <ActionButton purpose="link" linkIn="text" href="https://example.com/docs">Open the docs</ActionButton>
      <ActionButton purpose="link" linkIn="standalone" href="https://example.com/docs">Open the docs</ActionButton>
      {/* @ts-expect-error a link in text always has an address */}
      <ActionButton purpose="link" linkIn="text">Open the notes</ActionButton>
      <ActionButton purpose="link" linkIn="standalone" icon={BookOpen}>Open the notes</ActionButton>
      <ActionButton purpose="link" linkIn="text" href="https://example.com/docs" newTab>Open the docs</ActionButton>
      {/* @ts-expect-error a link in text is a plain anchor, never button-sized */}
      <ActionButton purpose="link" linkIn="text" href="https://example.com/docs" size="lg">Open the docs</ActionButton>
      {/* @ts-expect-error a link in text always goes to its address */}
      <ActionButton purpose="link" linkIn="text" href="https://example.com/docs" disabled>Open the docs</ActionButton>
      <ActionButton purpose="link" linkIn="standalone" href="https://example.com/docs" size="lg" disabled>Open the docs</ActionButton>
      {/* @ts-expect-error nor stretch across a cell */}
      <ActionButton purpose="link" linkIn="text" href="https://example.com/docs" width="fill">Open the docs</ActionButton>
      <ActionButton purpose="link" linkIn="standalone" width="fill">Open the notes</ActionButton>
      {/* @ts-expect-error nor does it load: it is words in a sentence */}
      <ActionButton purpose="link" linkIn="text" href="https://example.com/docs" loading>Open the docs</ActionButton>
      <ActionButton purpose="link" linkIn="standalone" loading>Open the notes</ActionButton>
      <ActionButton purpose="danger" icon={X} iconOnly loading={false}>Delete</ActionButton>
      {/* @ts-expect-error a new tab is a named choice, never a raw target */}
      <ActionButton purpose="link" linkIn="text" href="https://example.com/docs" target="_blank">Open the docs</ActionButton>
      {/* @ts-expect-error a new tab needs an address to open */}
      <ActionButton purpose="link" linkIn="standalone" newTab>Open the docs</ActionButton>
      {/* @ts-expect-error without an address the link is a button, so an anchor-only attribute is ignored */}
      <ActionButton purpose="link" linkIn="standalone" download>Open the notes</ActionButton>
      {/* @ts-expect-error media is anchor-only too */}
      <ActionButton purpose="link" linkIn="standalone" media="print">Open the notes</ActionButton>
      {/* @ts-expect-error as is hrefLang */}
      <ActionButton purpose="link" linkIn="standalone" hrefLang="en">Open the notes</ActionButton>
      {/* @ts-expect-error as is ping */}
      <ActionButton purpose="link" linkIn="standalone" ping="/track">Open the notes</ActionButton>
      {/* @ts-expect-error as is referrerPolicy */}
      <ActionButton purpose="link" linkIn="standalone" referrerPolicy="no-referrer">Open the notes</ActionButton>
      {/* @ts-expect-error as is the MIME type */}
      <ActionButton purpose="link" linkIn="standalone" type="text/html">Open the notes</ActionButton>
      {/* @ts-expect-error a link says whether it sits in text or alone */}
      <ActionButton purpose="link" href="https://example.com/docs">Open the docs</ActionButton>
      {/* @ts-expect-error the placement is one of the named kinds */}
      <ActionButton purpose="link" linkIn="row" href="https://example.com/docs">Open the docs</ActionButton>
      {/* @ts-expect-error a button's own prop never reaches an anchor */}
      <ActionButton purpose="link" linkIn="text" href="https://example.com/docs" focusableWhenDisabled>Open the docs</ActionButton>
      {/* @ts-expect-error nor the primitive's native-button choice */}
      <ActionButton purpose="link" linkIn="text" href="https://example.com/docs" nativeButton>Open the docs</ActionButton>
      {/* @ts-expect-error only a quiet button with words names where it sits */}
      <ActionButton purpose="quiet" icon={X}>Close</ActionButton>
      {/* @ts-expect-error the place is one of the named kinds, not a class */}
      <ActionButton purpose="quiet" quietIn="row" icon={X}>Close</ActionButton>
      {/* @ts-expect-error only a quiet button with words names a place */}
      <ActionButton purpose="standard" quietIn="toolbar" icon={X}>Add</ActionButton>
      {/* @ts-expect-error only the link purpose names a link placement */}
      <ActionButton purpose="standard" linkIn="text" icon={X}>Add</ActionButton>
      <ActionButton purpose="primary" href="https://example.com/notes" newTab>Open the notes</ActionButton>
      {/* @ts-expect-error a button that goes to an address never loads, so it never changes its element */}
      <ActionButton purpose="primary" href="https://example.com/notes" loading={false}>Open the notes</ActionButton>
      <ActionButton purpose="standard" href="https://example.com/notes" disabled>Open the notes</ActionButton>
      {/* @ts-expect-error an icon-only button reaches a finger by growing or around it, never by overhang */}
      <ActionButton purpose="quiet" icon={X} iconOnly touch="overhang">Close</ActionButton>
      <ActionButton purpose="quiet" icon={X} iconOnly size="sm" touch="around">Close</ActionButton>
      <ActionButton purpose="primary" size="xl">Sign in</ActionButton>
      {/* @ts-expect-error a button with words grows or overhangs; only an icon-only one reaches around */}
      <ActionButton purpose="standard" touch="around">Add</ActionButton>
      {/* @ts-expect-error a button's own prop never reaches an anchor */}
      <ActionButton purpose="danger" href="https://example.com/notes" focusableWhenDisabled>Open the notes</ActionButton>
      {/* @ts-expect-error a new tab needs an address to open */}
      <ActionButton purpose="primary" newTab>Open the notes</ActionButton>
      <ActionButton purpose="standard" width="fill">Cancel</ActionButton>
      <ActionButton purpose="primary" width="stretch">Take over</ActionButton>
      <ActionButton purpose="standard" icon={Plus} opensMenu>Sort</ActionButton>
      {/* @ts-expect-error an icon-only button's words are its name, with no room for a chevron */}
      <ActionButton purpose="standard" icon={Plus} iconOnly opensMenu>Sort</ActionButton>
      <ActionButton purpose="standard" listRow={{ height: 28, indentRem: 1 }}>Open the folder</ActionButton>
      {/* @ts-expect-error a list's row is as wide as the row */}
      <ActionButton purpose="standard" listRow={{ height: 28, indentRem: 1 }} width="fit">Open the folder</ActionButton>
      {/* @ts-expect-error and has no touch floor of its own */}
      <ActionButton purpose="standard" listRow={{ height: 28, indentRem: 1 }} touch="overhang">Open the folder</ActionButton>
      {/* @ts-expect-error nor is it an icon-only square */}
      <ActionButton purpose="standard" icon={X} iconOnly listRow={{ height: 28, indentRem: 1 }}>Open the folder</ActionButton>
      {/* @ts-expect-error a quiet button never takes an address */}
      <ActionButton purpose="quiet" quietIn="toolbar" href="https://example.com">Add</ActionButton>
      {/* @ts-expect-error nor does an icon-only one */}
      <ActionButton purpose="standard" icon={X} iconOnly href="https://example.com">Add</ActionButton>
      {/* @ts-expect-error an icon-only button keeps its square */}
      <ActionButton purpose="standard" icon={X} iconOnly width="fill">Add</ActionButton>
      <ActionButton purpose="standard" size="sm" pressed>100%</ActionButton>
      <ActionButton purpose="quiet" icon={X} iconOnly pressed={false}>Pin</ActionButton>
      <ActionButton purpose="standard" size="sm" icon={Plus} foldWords="phone" pressed={false}>Fit</ActionButton>
      <ActionButton purpose="standard" size="sm" icon={Plus} foldWords="narrowListHeader" opensMenu>Sort</ActionButton>
      {/* @ts-expect-error the words fold in a named place, never a class */}
      <ActionButton purpose="standard" icon={Plus} foldWords="max-md:sr-only">Fit</ActionButton>
      {/* @ts-expect-error a link never stays pressed */}
      <ActionButton purpose="link" linkIn="standalone" pressed>Open the notes</ActionButton>
      {/* @ts-expect-error nor does a button that goes to an address */}
      <ActionButton purpose="standard" href="https://example.com" pressed>Open</ActionButton>
      {/* @ts-expect-error words that fold away on a phone leave their icon behind */}
      <ActionButton purpose="standard" foldWords="phone">Fit</ActionButton>
      {/* @ts-expect-error an icon-only button has no words to fold */}
      <ActionButton purpose="standard" icon={X} iconOnly foldWords="phone">Fit</ActionButton>
      {/* @ts-expect-error the purpose decides the look, never a class */}
      <ActionButton purpose="standard" className="border-0">Add</ActionButton>
      {/* @ts-expect-error nor a style */}
      <ActionButton purpose="standard" style={{ color: "red" }}>Add</ActionButton>
      {/* @ts-expect-error nor an old variant */}
      <ActionButton purpose="standard" variant="ghost">Add</ActionButton>
      {/* @ts-expect-error a button says what it does */}
      <ActionButton purpose="standard" icon={Plus} />
      {/* @ts-expect-error an icon-only button needs its icon */}
      <ActionButton purpose="quiet" iconOnly>Close</ActionButton>
      {/* @ts-expect-error a link is words */}
      <ActionButton purpose="link" linkIn="text" icon={X} iconOnly>Close</ActionButton>
      {/* @ts-expect-error a split button is primary or standard */}
      <SplitButton purpose="quiet" onClick={() => {}} menuLabel="More" menu={null}>Go</SplitButton>
      {/* @ts-expect-error its arrow says what it opens */}
      <SplitButton purpose="primary" onClick={() => {}} menu={null}>Go</SplitButton>
      {/* @ts-expect-error nor a class */}
      <SplitButton purpose="primary" onClick={() => {}} menuLabel="More" menu={null} className="w-full">Go</SplitButton>
      <IconButtonGroup actions={[{ label: "Close", icon: X, onClick: () => {} }]} overContent />
      {/* @ts-expect-error an icon group holds at least one action */}
      <IconButtonGroup actions={[]} />
      {/* @ts-expect-error each action says its words */}
      <IconButtonGroup actions={[{ icon: X, onClick: () => {} }]} />
      {/* @ts-expect-error nor a class */}
      <IconButtonGroup actions={[{ label: "Close", icon: X, onClick: () => {} }]} className="rounded-full" />
      {/* @ts-expect-error nor a style */}
      <IconButtonGroup actions={[{ label: "Close", icon: X, onClick: () => {} }]} style={{ borderRadius: 999 }} />
      <StartAgentButton sessionId="s" tabId="t" onStart={() => {}} place="band">Start</StartAgentButton>
      {/* @ts-expect-error a Start says where it sits, never a class */}
      <StartAgentButton sessionId="s" tabId="t" onStart={() => {}} place="band" className="h-7">Start</StartAgentButton>
    </>
  )
}
