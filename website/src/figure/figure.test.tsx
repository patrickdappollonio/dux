import { renderToStaticMarkup } from "react-dom/server"
import { describe, expect, it } from "vitest"

import { AgentTabsStrip } from "@/components/AgentTabsStrip"
import { ChangedFiles } from "@/components/ChangedFiles"
import { AGENT_PLACEHOLDER } from "@/components/ComposeBar"
import { InsetHeader } from "@/components/InsetHeader"
import { AppSidebar } from "@/components/Sidebar"
import { SidebarProvider } from "@/components/ui/sidebar"

import { PhoneFigure } from "./PhoneFigure"
import { TourTerminal } from "./TourTerminal"
import { WebUIFigure } from "./WebUIFigure"
import { seedFigureWorkspace } from "./seed"
import { MOMENTS, spineAt, STILL_AT, STILL_MOMENT } from "./workspace"

// THE DRIFT GUARD.
//
// The homepage figure renders the web UI's REAL components to static HTML at
// build time. That coupling is the whole value of it and also its whole risk: a
// change in the app that makes one of these components need a browser (a
// `window` read during render, an eager import of something DOM-bound, a hook
// that has no server snapshot) would turn the homepage into a blank rectangle,
// and nobody editing `crates/dux-web/web` has any reason to look at the website.
//
// So it is enforced rather than trusted. Every component the figure imports is
// rendered here STANDALONE, under a plain Node environment with no jsdom, which
// is the same environment the Astro build renders it in. If one stops rendering
// there, this test fails, `npm test` fails, and the build that runs it fails
// loudly instead of shipping an empty figure.
//
// Keep this list equal to what `WebUIFigure.tsx` imports. Adding a component to
// the figure means adding a case here.

seedFigureWorkspace()

const focusedSessionId = STILL_MOMENT.focused
const session = spineAt(STILL_MOMENT).sessions.find((s) => s.id === focusedSessionId)!

// Each entry renders one real component on its own. `AppSidebar` and the tab
// strip both read the sidebar context, so those go inside the real provider,
// which is itself one of the imported pieces.
const CASES: { name: string; render: () => string }[] = [
  {
    name: "AppSidebar",
    render: () =>
      renderToStaticMarkup(
        <SidebarProvider open>
          <AppSidebar />
        </SidebarProvider>,
      ),
  },
  { name: "InsetHeader", render: () => renderToStaticMarkup(<InsetHeader />) },
  {
    name: "AgentTabsStrip",
    render: () =>
      renderToStaticMarkup(
        <SidebarProvider open>
          <AgentTabsStrip session={session} activeTabId={focusedSessionId} />
        </SidebarProvider>,
      ),
  },
  { name: "ChangedFiles", render: () => renderToStaticMarkup(<ChangedFiles />) },
  { name: "TourTerminal", render: () => renderToStaticMarkup(<TourTerminal at={STILL_AT} />) },
]

describe("web UI figure", () => {
  it.each(CASES)("$name renders to static HTML outside a browser", ({ render }) => {
    const html = render()
    expect(html.length).toBeGreaterThan(0)
    expect(html).toContain("<")
  })

  // The composed figure, which is what the homepage actually ships. Asserting on
  // the workspace's CONTENT rather than on markup shape: if the store seed ever
  // stops reaching the components, every one of these disappears while the
  // wrapper divs stay, and a length check alone would not notice.
  it("renders the whole figure with the recording's workspace and output in it", () => {
    const html = renderToStaticMarkup(<WebUIFigure terminal={<TourTerminal at={STILL_AT} />} />)
    for (const needle of [
      "login-redirect", // the focused agent
      "cache-warmup", // a sibling agent, from the sidebar's flat list
      "demo-api", // a project
      "demo-web", // a second project
      "tests/redirect.rs", // a changed file in the changes pane
      "One lookup per login now", // the agent's last words in the recording
    ]) {
      expect(html).toContain(needle)
    }
  })

  // The hero's web UI follows the recording: the moment the selection moves, the agent
  // that needs the person and the files it changed each reach the rendered page.
  it("renders each moment of the recording as the web UI would show it", () => {
    const at = (ms: number) => {
      const moment = [...MOMENTS].reverse().find((m) => m.at <= ms)!
      seedFigureWorkspace(moment)
      return renderToStaticMarkup(<WebUIFigure terminal={null} />)
    }
    try {
      expect(at(1000)).not.toContain("src/retry.rs")
      expect(at(5000)).toContain("src/retry.rs")
      expect(at(7000)).toContain("Needs you")
      expect(at(17000)).toContain("tests/redirect.rs")
      expect(at(18000)).not.toContain("Needs you")
    } finally {
      seedFigureWorkspace()
    }
  })

  // Zero client JavaScript is a hard requirement of the figure, and the way it
  // would break is a component reaching for a browser API during render and
  // someone "fixing" it with a client directive. A render that throws here says
  // so before that choice is ever available.
  it("needs no browser globals during render", () => {
    expect(typeof window).toBe("undefined")
    expect(typeof document).toBe("undefined")
    expect(() => renderToStaticMarkup(<WebUIFigure terminal={<TourTerminal at={STILL_AT} />} />)).not.toThrow()
  })
})

// The hero's phone is the app's own phone screen; the agent it names has to be the one
// whose output the recording shows at that moment, and the phone's input rows sit under it.
describe("phone figure", () => {
  const at = (moment: (typeof MOMENTS)[number]) => {
    seedFigureWorkspace(moment)
    try {
      return renderToStaticMarkup(<PhoneFigure />)
    } finally {
      seedFigureWorkspace()
    }
  }

  it("names the selected agent and its project in the top bar, over the terminal and its keys", () => {
    const first = at(MOMENTS[0])
    const header = first.slice(first.indexOf("<header"), first.indexOf("</header>"))
    expect(header).toContain("retry-budget")
    expect(header).toContain("demo-api")
    for (const needle of ["data-hero-term", "PgUp", AGENT_PLACEHOLDER]) expect(first).toContain(needle)
    expect(first.indexOf("<header")).toBeLessThan(first.indexOf("data-hero-term"))
    expect(first.indexOf("data-hero-term")).toBeLessThan(first.indexOf("PgUp"))
  })

  it("follows the selection to the agent the recording moves to", () => {
    const moved = at(MOMENTS.find((moment) => moment.focused === "login-redirect")!)
    const header = moved.slice(moved.indexOf("<header"), moved.indexOf("</header>"))
    expect(header).toContain("login-redirect")
    expect(header).toContain("demo-web")
  })
})
