import { BookOpen, Bot, ChevronDown, FolderOpen, Maximize2, Minimize2, Plus, Trash2, X, type LucideIcon } from "lucide-react"
import { Fragment } from "react"

import {
  ActionButton,
  BUTTON_PURPOSES,
  BUTTON_SIZES,
  QUIET_PLACES,
  type ButtonPurpose,
  type ButtonSize,
  type ButtonWidth,
  type QuietPlace,
} from "@/components/ui/action-button"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { IconButtonGroup, type IconButtonGroupProps } from "@/components/ui/icon-button-group"
import { SplitButton, type SplitButtonPurpose } from "@/components/ui/split-button"
import { STATES, type State } from "@/gallery/states"

const PLACE_WORDS: Record<QuietPlace, string> = {
  toolbar: "toolbar",
  menu: "menu",
  tabStrip: "tab strip",
  list: "list",
  controlStrip: "control strip",
}
const QUIET_WHERE = `${QUIET_PLACES.slice(0, -1).map((place) => PLACE_WORDS[place]).join(", ")} or ${PLACE_WORDS[QUIET_PLACES[QUIET_PLACES.length - 1]]}`

const SAMPLE: Record<ButtonPurpose, { words: string; icon?: LucideIcon; forWhat: string }> = {
  primary: { words: "Create agent", icon: Plus, forWhat: "The main action of a surface, filled." },
  standard: { words: "Browse…", icon: FolderOpen, forWhat: "Any other real action, outlined." },
  quiet: {
    words: "Edit providers…",
    icon: Bot,
    forWhat: `No border or fill at rest: icon-only controls, and items in a ${QUIET_WHERE}.`,
  },
  danger: { words: "Delete agent…", icon: Trash2, forWhat: "A destructive action." },
  link: { words: "Open the docs", icon: BookOpen, forWhat: "Words that go somewhere, underlined at rest." },
}

/** Where the open state applies: buttons whose look marks the menu they opened. */
const OPENS: readonly ButtonPurpose[] = ["standard", "quiet"]
const SPLITS: readonly SplitButtonPurpose[] = ["primary", "standard"]

const ICON_GROUP_PAIR: IconButtonGroupProps["actions"] = [
  { label: "Hide terminals", icon: ChevronDown, onClick: () => {} },
  { label: "Maximize terminal", icon: Maximize2, onClick: () => {} },
]
const ICON_GROUP_ONE: IconButtonGroupProps["actions"] = [
  { label: "Restore the split", icon: Minimize2, onClick: () => {} },
]

function withLastDisabled(actions: IconButtonGroupProps["actions"]): IconButtonGroupProps["actions"] {
  const [first, ...rest] = actions.map((action, i) => ({ ...action, disabled: i === actions.length - 1 }))
  return [first, ...rest]
}

function Menu() {
  return (
    <DropdownMenuContent align="start">
      <DropdownMenuItem>
        <FolderOpen />
        Open a folder…
      </DropdownMenuItem>
      <DropdownMenuItem>
        <Bot />
        Edit providers…
      </DropdownMenuItem>
    </DropdownMenuContent>
  )
}

function Cell({ purpose, size, iconOnly, state }: { purpose: ButtonPurpose; size: ButtonSize; iconOnly: boolean; state: State }) {
  const { words, icon } = SAMPLE[purpose]
  const button =
    purpose === "link" ? (
      <ActionButton
        purpose="link"
        linkIn="standalone"
        size={size}
        icon={icon}
        href="https://example.com/docs"
        disabled={state === "disabled"}
        loading={state === "loading"}
      >
        {words}
      </ActionButton>
    ) : iconOnly ? (
      <ActionButton
        purpose={purpose}
        size={size}
        icon={icon ?? Plus}
        iconOnly
        disabled={state === "disabled"}
        loading={state === "loading"}
      >
        {words}
      </ActionButton>
    ) : purpose === "quiet" ? (
      <ActionButton
        purpose="quiet"
        quietIn="controlStrip"
        size={size}
        icon={icon}
        disabled={state === "disabled"}
        loading={state === "loading"}
      >
        {words}
      </ActionButton>
    ) : (
      <ActionButton purpose={purpose} size={size} icon={icon} disabled={state === "disabled"} loading={state === "loading"}>
        {words}
      </ActionButton>
    )
  if (state !== "open") return button
  if (!OPENS.includes(purpose)) return <span className="text-xs text-muted-foreground">does not apply</span>
  return (
    <DropdownMenu>
      <DropdownMenuTrigger render={button} />
      <Menu />
    </DropdownMenu>
  )
}

const LONG = "Open the folder that holds every worktree"
const WIDTHS: { width: Exclude<ButtonWidth, "fit"> | "listRow"; words: string }[] = [
  { width: "fill", words: LONG },
  { width: "stretch", words: "Take over" },
  { width: "row", words: LONG },
  { width: "rowWrap", words: LONG },
  { width: "listRow", words: LONG },
  { width: "shrink", words: LONG },
]

function NoIcon({ purpose, loading }: { purpose: ButtonPurpose; loading: boolean }) {
  const { words } = SAMPLE[purpose]
  if (purpose === "link") {
    return (
      <ActionButton purpose="link" linkIn="standalone" loading={loading}>
        {words}
      </ActionButton>
    )
  }
  if (purpose === "quiet") {
    return (
      <ActionButton purpose="quiet" quietIn="controlStrip" loading={loading}>
        {words}
      </ActionButton>
    )
  }
  return (
    <ActionButton purpose={purpose} loading={loading}>
      {words}
    </ActionButton>
  )
}

function StateHeads({ first }: { first: string }) {
  return (
    <thead>
      <tr className="text-left text-xs text-muted-foreground">
        <th scope="col" className="py-2 pr-4 font-medium">
          {first}
        </th>
        {STATES.map((state) => (
          <th key={state} scope="col" className="py-2 pr-4 font-medium">
            {state}
          </th>
        ))}
      </tr>
    </thead>
  )
}

/** Every purpose at every size in every state, the split button and the icon group, drawn by
 * the real components. Served only by `buttons.html` in the preview container,
 * never by the app. */
export function ButtonGallery() {
  return (
    <main className="min-h-svh bg-background px-4 py-6 text-foreground md:px-8">
      <h1 className="text-lg font-semibold">Buttons</h1>
      <p className="mt-1 max-w-prose text-sm text-muted-foreground">
        A screen asks for a button by what it is for. The hover, focus and pressed columns are drawn by the photo
        script; by hand, point at, Tab to or press a button. Open a menu with a click.
      </p>
      {BUTTON_PURPOSES.map((purpose) => (
        <section key={purpose} data-purpose={purpose} aria-labelledby={`purpose-${purpose}`} className="mt-8">
          <h2 id={`purpose-${purpose}`} className="text-base font-semibold">
            {purpose}
          </h2>
          <p className="text-sm text-muted-foreground">{SAMPLE[purpose].forWhat}</p>
          {purpose === "link" ? (
            <>
              <p data-link-line className="mt-2 text-sm">
                In a sentence, with an address and with an icon: read{" "}
                <ActionButton purpose="link" linkIn="text" href="https://example.com/docs">the docs</ActionButton>{" "}
                and{" "}
                <ActionButton purpose="link" linkIn="text" href="https://example.com/docs" icon={BookOpen}>
                  the guide
                </ActionButton>{" "}
                now.
              </p>
              <p className="mt-2 text-sm">
                On a row of its own, outside any sentence, with an address and as one that does something:
              </p>
              <div data-link-standalone className="mt-1 flex flex-col items-start gap-1">
                <div>
                  <ActionButton purpose="link" linkIn="standalone" href="https://example.com/docs">
                    Open the docs on its own
                  </ActionButton>
                </div>
                <div>
                  <ActionButton purpose="link" linkIn="standalone">Do something on its own</ActionButton>
                </div>
              </div>
            </>
          ) : null}
          <div className="mt-2 w-full overflow-x-auto">
            <table className="min-w-max border-separate border-spacing-y-2">
              <StateHeads first="size" />
              <tbody>
                {BUTTON_SIZES.map((size) => (
                  <Fragment key={size}>
                    {[false, true].map((iconOnly) =>
                      iconOnly && purpose === "link" ? null : (
                        <tr key={String(iconOnly)} data-size={size} data-icon-only={iconOnly ? "" : undefined}>
                          <th scope="row" className="pr-4 text-left text-xs font-normal text-muted-foreground">
                            {iconOnly ? `${size}, icon only` : size}
                          </th>
                          {STATES.map((state) => (
                            <td
                              key={state}
                              data-state={state}
                              data-open-cell={state === "open" && OPENS.includes(purpose) ? `${purpose}-${size}${iconOnly ? "-icon" : ""}` : undefined}
                              className="pr-4"
                            >
                              <Cell purpose={purpose} size={size} iconOnly={iconOnly} state={state} />
                            </td>
                          ))}
                        </tr>
                      ),
                    )}
                  </Fragment>
                ))}
              </tbody>
            </table>
          </div>
        </section>
      ))}
      {SPLITS.map((purpose) => (
        <section key={purpose} data-split={purpose} aria-labelledby={`split-${purpose}`} className="mt-8">
          <h2 id={`split-${purpose}`} className="text-base font-semibold">
            split button, {purpose}
          </h2>
          <p className="text-sm text-muted-foreground">
            A main action and an arrow that opens a menu of further choices. The states show the main half; focus and
            open are the arrow's. Disabled disables both halves; loading is the main half's, and the arrow opens nothing
            while it shows.
          </p>
          <div className="mt-2 w-full overflow-x-auto">
            <table className="min-w-max border-separate border-spacing-y-2">
              <StateHeads first="size" />
              <tbody>
                {BUTTON_SIZES.map((size) => (
                  <tr key={size} data-size={size}>
                    <th scope="row" className="pr-4 text-left text-xs font-normal text-muted-foreground">
                      {size}
                    </th>
                    {STATES.map((state) => (
                      <td
                        key={state}
                        data-state={state}
                        data-open-cell={state === "open" ? `split-${purpose}-${size}` : undefined}
                        className="pr-4"
                      >
                        <SplitButton
                          purpose={purpose}
                          size={size}
                          icon={Plus}
                          disabled={state === "disabled"}
                          loading={state === "loading"}
                          onClick={() => {}}
                          menuLabel="More ways to start"
                          menu={<Menu />}
                        >
                          New agent…
                        </SplitButton>
                      </td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </section>
      ))}
      <section data-icon-group aria-labelledby="icon-group" className="mt-8">
        <h2 id="icon-group" className="text-base font-semibold">
          icon group
        </h2>
        <p className="text-sm text-muted-foreground">
          Icon actions side by side in one outlined shape, a divider between each, each half its own button with its
          own tooltip; one action is one squared icon button. The states show the first half; disabled disables the
          last. It neither loads nor opens a menu.
        </p>
        <div className="mt-2 w-full overflow-x-auto">
          <table className="min-w-max border-separate border-spacing-y-2">
            <StateHeads first="size" />
            <tbody>
              {BUTTON_SIZES.map((size) => (
                <Fragment key={size}>
                  {[ICON_GROUP_PAIR, ICON_GROUP_ONE].map((actions) => (
                    <tr key={actions.length} data-size={size}>
                      <th scope="row" className="pr-4 text-left text-xs font-normal text-muted-foreground">
                        {actions.length === 1 ? `${size}, one action` : size}
                      </th>
                      {STATES.map((state) => (
                        <td key={state} data-state={state} className="pr-4">
                          {state === "loading" || state === "open" ? (
                            <span className="text-xs text-muted-foreground">does not apply</span>
                          ) : (
                            <IconButtonGroup
                              size={size}
                              actions={state === "disabled" ? withLastDisabled(actions) : actions}
                            />
                          )}
                        </td>
                      ))}
                    </tr>
                  ))}
                </Fragment>
              ))}
            </tbody>
          </table>
        </div>
      </section>
      <section data-no-icon-loading aria-labelledby="no-icon-loading" className="mt-8">
        <h2 id="no-icon-loading" className="text-base font-semibold">
          loading without an icon
        </h2>
        <p className="text-sm text-muted-foreground">
          A button without an icon reserves nothing for the spinner, so it grows by the spinner while it loads.
        </p>
        <div className="mt-2 w-full overflow-x-auto">
          <table className="min-w-max border-separate border-spacing-y-2">
            <thead>
              <tr className="text-left text-xs text-muted-foreground">
                <th scope="col" className="py-2 pr-4 font-medium">
                  purpose
                </th>
                <th scope="col" className="py-2 pr-4 font-medium">
                  rest
                </th>
                <th scope="col" className="py-2 pr-4 font-medium">
                  loading
                </th>
              </tr>
            </thead>
            <tbody>
              {BUTTON_PURPOSES.map((purpose) => (
                <tr key={purpose} data-purpose-row={purpose}>
                  <th scope="row" className="pr-4 text-left text-xs font-normal text-muted-foreground">
                    {purpose}
                  </th>
                  {[false, true].map((loading) => (
                    <td key={String(loading)} data-state={loading ? "loading" : "rest"} className="pr-4">
                      <NoIcon purpose={purpose} loading={loading} />
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </section>
      <section data-widths aria-labelledby="widths" className="mt-8">
        <h2 id="widths" className="text-base font-semibold">
          widths
        </h2>
        <p className="text-sm text-muted-foreground">
          Each in a cell narrower than its words, but stretch, which is a card's one action. Fill stretches across
          the cell and wraps its words, centred; stretch spans the cell at the button's own height; a row
          starts its words at the cell's edge and ends a label too long in an ellipsis; a wrapping row wraps it; a
          list's row is exactly as tall as the list's rows and indents its icon as they do; shrink is as wide as its
          words until its row runs short, then ends them in an ellipsis.
        </p>
        <div className="mt-2 flex flex-wrap items-start gap-6">
          {WIDTHS.map(({ width, words }) => (
            <figure key={width} className="flex flex-col gap-1">
              <figcaption className="text-xs text-muted-foreground">{width}</figcaption>
              {/* A shrinking button gives way only to a row that holds it. */}
              <div
                data-width={width}
                className={`w-48 rounded-md border border-dashed border-border${width === "shrink" ? " flex" : ""}`}
              >
                {width === "listRow" ? (
                  <ActionButton purpose="standard" icon={FolderOpen} listRow={{ height: 28, indentRem: 1.25 }}>
                    {words}
                  </ActionButton>
                ) : (
                  <ActionButton purpose="standard" icon={FolderOpen} width={width}>
                    {words}
                  </ActionButton>
                )}
              </div>
            </figure>
          ))}
        </div>
      </section>
      <section data-placements aria-labelledby="placements" className="mt-8">
        <h2 id="placements" className="text-base font-semibold">
          menus and corners
        </h2>
        <p className="text-sm text-muted-foreground">
          A button that opens a menu ends in a chevron, and in a spinner while an action from its menu works. An icon-only button in a surface's corner keeps its square and
          reaches a finger's 40px around it, shown here by its dashed press area.
        </p>
        <div className="mt-2 flex flex-wrap items-start gap-6">
          <div data-opens-menu className="flex items-center gap-2">
            <DropdownMenu>
              <DropdownMenuTrigger
                render={
                  <ActionButton purpose="standard" icon={FolderOpen} opensMenu>
                    Sort
                  </ActionButton>
                }
              />
              <Menu />
            </DropdownMenu>
            <DropdownMenu>
              <DropdownMenuTrigger
                render={
                  <ActionButton purpose="quiet" quietIn="controlStrip" size="xs" opensMenu>
                    UTF-8
                  </ActionButton>
                }
              />
              <Menu />
            </DropdownMenu>
            <DropdownMenu>
              <DropdownMenuTrigger
                render={
                  <ActionButton purpose="standard" size="lg" opensMenu="working">
                    3 selected
                  </ActionButton>
                }
              />
              <Menu />
            </DropdownMenu>
          </div>
          <div data-around className="relative h-24 w-48 rounded-lg border bg-card">
            <div className="absolute top-2 right-2 rounded-lg outline outline-1 outline-offset-[6px] outline-dashed outline-muted-foreground/50">
              <ActionButton purpose="quiet" size="sm" icon={X} iconOnly touch="around">
                Close
              </ActionButton>
            </div>
          </div>
        </div>
      </section>
      <section data-toggles aria-labelledby="toggles" className="mt-8">
        <h2 id="toggles" className="text-base font-semibold">
          toggles and folding words
        </h2>
        <p className="text-sm text-muted-foreground">
          A toggle stays pressed while it is on, filled, and says so to a screen reader; off, it keeps its purpose's
          look. Words that fold leave only the icon on a phone, in the middle of the button, the words still its name;
          the second line folds at every size.
        </p>
        <div className="mt-2 flex flex-wrap items-center gap-6">
          {[true, false].map((on) => (
            <div key={String(on)} data-toggle={on ? "on" : "off"} className="flex items-center gap-2">
              <ActionButton purpose="standard" size="sm" pressed={on}>
                100%
              </ActionButton>
              <ActionButton purpose="standard" size="sm" icon={Maximize2} foldWords="phone" pressed={on}>
                Fit
              </ActionButton>
              <ActionButton purpose="quiet" icon={Minimize2} iconOnly pressed={on}>
                Restore the split
              </ActionButton>
            </div>
          ))}
        </div>
        <div className="mt-2 flex flex-wrap items-center gap-6">
          {BUTTON_SIZES.map((size) => (
            <div key={size} data-fold={size}>
              <ActionButton purpose="standard" size={size} icon={Maximize2} foldWords="phone">
                Fit
              </ActionButton>
            </div>
          ))}
        </div>
      </section>
      <section data-wrapped aria-labelledby="wrapped" className="mt-8">
        <h2 id="wrapped" className="text-base font-semibold">
          through a menu trigger
        </h2>
        <p className="text-sm text-muted-foreground">
          Rendered by a menu's trigger, which gives it a name of its own, a button keeps its own pointer: a hand only
          when it can be pressed.
        </p>
        <div className="mt-2 w-full overflow-x-auto">
          <table className="min-w-max border-separate border-spacing-y-2">
            <tbody>
              <tr>
                {(["rest", "disabled", "loading"] as const).map((state) => (
                  <td key={state} data-state={state} className="pr-4">
                    <DropdownMenu>
                      <DropdownMenuTrigger
                        disabled={state === "disabled"}
                        render={
                          <ActionButton
                            purpose="standard"
                            icon={FolderOpen}
                            opensMenu
                            disabled={state === "disabled"}
                            loading={state === "loading"}
                          >
                            {state === "rest" ? "Sort" : state === "disabled" ? "Sort, disabled" : "Sort, loading"}
                          </ActionButton>
                        }
                      />
                      <Menu />
                    </DropdownMenu>
                  </td>
                ))}
              </tr>
            </tbody>
          </table>
        </div>
      </section>
      <div data-gallery-tail aria-hidden="true" className="h-96" />
    </main>
  )
}
