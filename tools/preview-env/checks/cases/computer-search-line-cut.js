// A row's search match line keeps its lit characters visible and lit at narrow
// list widths, drops words far from the match first, puts an ellipsis on every
// hidden side, keeps the start whole for an early match, and leaves a line that
// fits untouched.

const SEARCH_FIELD = 'input[aria-label="Search agents and terminals"]'
const RESIZE_HANDLE = '[role="separator"][aria-label="Resize sidebar"]'
const LONG_REPO = "acme-corp/platform-observability-infrastructure-service"

async function ensurePullRequest(ctx, H, session) {
  const has77 = [...(session.prs || []), ...(session.prs_hidden || [])].some(
    (pr) => pr.owner_repo === "acme/infra" && pr.number === 77,
  )
  if (has77) return
  ctx.after(async () => {
    await H.lib
      .api("DELETE", `/api/v1/sessions/${session.id}/pull-requests`, {
        host: "github.com",
        owner_repo: "acme/infra",
        number: 77,
      })
      .catch(() => {})
  })
  await H.lib.api("POST", `/api/v1/sessions/${session.id}/pull-requests`, { pr: "acme/infra#77" })
  await H.until(
    async () => {
      const list = await H.lib.get("/api/v1/sessions")
      const now = list.find((s) => s.id === session.id)
      return Boolean(now && (now.prs || []).some((pr) => pr.owner_repo === "acme/infra" && pr.number === 77))
    },
    "acme/infra#77 to appear on fix-login-redirect",
    { timeout: 10000 },
  )
}

async function dragSidebarTo(dev, targetPx, H) {
  const handle = await H.waitFor(
    dev.page,
    (sel) => {
      const el = document.querySelector(sel)
      if (!el) return null
      const r = el.getBoundingClientRect()
      return r.width > 0 && r.height > 0 ? { x: r.x + r.width / 2, y: r.y + r.height / 2 } : null
    },
    "the sidebar resize handle",
    { arg: RESIZE_HANDLE },
  )
  await dev.page.mouse.move(handle.x, handle.y)
  await dev.page.mouse.down()
  await dev.page.mouse.move(targetPx, handle.y, { steps: 10 })
  await dev.page.mouse.up()
  await H.frames(dev.page)
  await H.waitFor(
    dev.page,
    (want) => {
      const side = document.querySelector('[data-slot="sidebar"]')
      if (!side) return { ok: false, seen: "no sidebar" }
      const w = Math.round(side.getBoundingClientRect().width)
      return Math.abs(w - want) <= 8 ? w : { ok: false, seen: `sidebar width ${w}px` }
    },
    `the sidebar to settle near ${targetPx}px`,
    { arg: targetPx },
  )
  await H.frames(dev.page)
}

async function typeSearch(dev, query, H) {
  await H.waitFor(
    dev.page,
    (sel) => document.querySelector(sel) !== null,
    "the sidebar search field",
    { arg: SEARCH_FIELD },
  )
  await dev.page.evaluate((sel) => {
    const el = document.querySelector(sel)
    el.focus()
    el.select()
  }, SEARCH_FIELD)
  await dev.page.keyboard.press("Backspace")
  if (query) await dev.page.keyboard.type(query)
  await H.frames(dev.page)
}

async function readSearchLine(dev, sessionId, expectedMark, H) {
  return H.waitFor(
    dev.page,
    ({ id, want }) => {
      const row = document.querySelector(`[data-sidebar-row="agent:${id}"]`)
      if (!row) return { ok: false, seen: `row agent:${id} not shown` }
      const line = row.querySelector('[data-slot="row-search-line"]')
      if (!line) return { ok: false, seen: "row has no search line" }
      const mark = line.querySelector("mark")
      if (!mark) return { ok: false, seen: `search line "${line.textContent}" has no <mark>` }
      if (mark.textContent !== want) {
        return { ok: false, seen: `lit "${mark.textContent}" in "${line.textContent}"` }
      }
      const lr = line.getBoundingClientRect()
      const mr = mark.getBoundingClientRect()
      return {
        text: line.textContent || "",
        markText: mark.textContent || "",
        scrollWidth: line.scrollWidth,
        clientWidth: line.clientWidth,
        lineLeft: lr.left,
        lineRight: lr.right,
        markLeft: mr.left,
        markRight: mr.right,
        markWidth: mr.width,
      }
    },
    `a search line lighting "${expectedMark}" on agent:${sessionId}`,
    { arg: { id: sessionId, want: expectedMark } },
  )
}

function expectLayoutClean(H, label, m) {
  H.expect(
    m.scrollWidth <= m.clientWidth,
    `${label}: the rendered search line "${m.text}" overflows its box (scrollWidth ${m.scrollWidth}px > clientWidth ${m.clientWidth}px)`,
  )
  H.expect(
    m.markWidth > 0 && m.markLeft >= m.lineLeft - 0.5 && m.markRight <= m.lineRight + 0.5,
    `${label}: the lit "${m.markText}" (${Math.round(m.markLeft)}-${Math.round(m.markRight)}) sits outside the line's box (${Math.round(m.lineLeft)}-${Math.round(m.lineRight)}) in "${m.text}"`,
  )
}

// Rewrites `acme/infra` to a long repository name on this page only, so the
// check exercises a middle match without mutating the seeded workspace.
async function installLongRepoRewrite(page, longRepo) {
  await page.evaluateOnNewDocument((repo) => {
    const patch = (text) => (text.includes("acme/infra") ? text.replaceAll("acme/infra", repo) : text)
    const origFetch = window.fetch.bind(window)
    window.fetch = async (...args) => {
      const res = await origFetch(...args)
      const url = typeof args[0] === "string" ? args[0] : args[0]?.url || ""
      if (!url.includes("/api/v1/workspace") && !url.includes("/api/v1/sessions")) return res
      const body = await res.text()
      return new Response(patch(body), { status: res.status, statusText: res.statusText, headers: res.headers })
    }
    const OrigWS = window.WebSocket
    window.WebSocket = class extends OrigWS {
      addEventListener(type, listener, opts) {
        if (type !== "message") return super.addEventListener(type, listener, opts)
        return super.addEventListener(
          type,
          (ev) => {
            if (typeof ev.data === "string" && ev.data.includes("acme/infra")) {
              listener(new MessageEvent("message", { data: patch(ev.data) }))
              return
            }
            listener(ev)
          },
          opts,
        )
      }
      set onmessage(fn) {
        super.onmessage = fn
          ? (ev) => {
              if (typeof ev.data === "string" && ev.data.includes("acme/infra")) {
                fn.call(this, new MessageEvent("message", { data: patch(ev.data) }))
                return
              }
              fn.call(this, ev)
            }
          : null
      }
    }
  }, longRepo)
}

module.exports = {
  protects:
    "When the sidebar is narrow, a row's search match line keeps its lit characters inside the box without overflowing, keeps words next to the match, marks every hidden side with an ellipsis, keeps the start whole for an early match, and leaves a line that fits untouched.",
  async run(ctx, H) {
    const by = await H.lib.agents()
    const fix = by["fix-login-redirect"]
    H.expect(fix, "the seeded workspace should have fix-login-redirect; it does not")
    await ensurePullRequest(ctx, H, fix)

    // 1. Seeded pull request at narrow (244px) and wide (400px) sidebar widths.
    const dev = await H.device(ctx, "computer")
    await H.goto(dev, "")
    await dragSidebarTo(dev, 244, H)

    // Match at the end: cuts the far left, keeps "acme/infra" whole, leading "…" only.
    await typeSearch(dev, "infra", H)
    const narrowEnd = await readSearchLine(dev, fix.id, "infra", H)
    expectLayoutClean(H, 'narrow "infra"', narrowEnd)
    H.expect(
      narrowEnd.text.startsWith("…") && !narrowEnd.text.endsWith("…"),
      `narrow "infra" should put an ellipsis only on its hidden left side; got "${narrowEnd.text}"`,
    )
    H.expect(
      narrowEnd.text.includes("from acme/infra"),
      `narrow "infra" should keep the words next to the match ("from acme/infra"); got "${narrowEnd.text}"`,
    )

    // Match near the start: keeps "Pull request #77" whole, cuts only the tail.
    await typeSearch(dev, "#77", H)
    const narrowStart = await readSearchLine(dev, fix.id, "#77", H)
    expectLayoutClean(H, 'narrow "#77"', narrowStart)
    H.expect(
      !narrowStart.text.startsWith("…") && narrowStart.text.endsWith("…"),
      `narrow "#77" should keep the start whole and put an ellipsis only at the tail; got "${narrowStart.text}"`,
    )
    H.expect(
      narrowStart.text.startsWith("Pull request #77 from "),
      `narrow "#77" should keep "Pull request #77 from " intact; got "${narrowStart.text}"`,
    )

    // Wide sidebar: both lines fit untouched with no ellipsis.
    await dragSidebarTo(dev, 400, H)
    await typeSearch(dev, "infra", H)
    const wideEnd = await readSearchLine(dev, fix.id, "infra", H)
    expectLayoutClean(H, 'wide "infra"', wideEnd)
    H.expect(
      wideEnd.text === "Has a pull request from acme/infra",
      `wide "infra" should show the full uncut line; got "${wideEnd.text}"`,
    )

    await typeSearch(dev, "#77", H)
    const wideStart = await readSearchLine(dev, fix.id, "#77", H)
    expectLayoutClean(H, 'wide "#77"', wideStart)
    H.expect(
      wideStart.text === "Pull request #77 from acme/infra",
      `wide "#77" should show the full uncut line; got "${wideStart.text}"`,
    )

    // 2. Long repository name: middle match cuts both sides, end match cuts left, start cuts right.
    const longDev = await H.device(ctx, "computer")
    await installLongRepoRewrite(longDev.page, LONG_REPO)
    await H.goto(longDev, "")
    await dragSidebarTo(longDev, 244, H)

    await typeSearch(longDev, "observability", H)
    const mid = await readSearchLine(longDev, fix.id, "observability", H)
    expectLayoutClean(H, 'long repo "observability"', mid)
    H.expect(
      mid.text.startsWith("…") && mid.text.endsWith("…"),
      `long repo "observability" should mark both hidden sides with an ellipsis; got "${mid.text}"`,
    )
    H.expect(
      mid.text.includes("platform-observability"),
      `long repo "observability" should keep adjacent text ("platform-observability"); got "${mid.text}"`,
    )

    await typeSearch(longDev, "service", H)
    const end = await readSearchLine(longDev, fix.id, "service", H)
    expectLayoutClean(H, 'long repo "service"', end)
    H.expect(
      end.text.startsWith("…") && !end.text.endsWith("…") && end.text.includes("infrastructure-service"),
      `long repo "service" should keep "infrastructure-service" behind a leading ellipsis only; got "${end.text}"`,
    )
  },
}
