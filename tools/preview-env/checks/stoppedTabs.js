// What the checks of a stopped tab's card share: an agent whose first tab ended
// because its conversation did not open, a second tab that has that conversation
// open, and the read of the card a person sees.
//
// The tab runs a stand-in that runs as a provider naming Claude as its CLI (the
// stand-in is the stopped-tab scene's, `screens/fixtures/claude-gone`): its first
// start gets a conversation of its own, and a start that reopens it ends as Claude
// does when the transcript is not there.

const DUX_HOME = "/data/dux"
const CONFIG = `${DUX_HOME}/config.toml`
// The same backup path `run.js` looks for and puts back after an interrupted run.
const BACKUP = "/data/checks-config.toml.orig"
const STAND_IN = "/data/claude-checks"
const PROVIDER = "claude-checks"
const AGENT = "checks-stopped-tab"

// What the stand-in leaves beside itself, which `run.js` need not know: it is
// overwritten by the next run's install.
const STAND_IN_FILES = `${STAND_IN} ${STAND_IN}-last-id ${STAND_IN}-reports-as ${STAND_IN}-reported`

// The provider set as dux reports it, written back whole with or without this one.
async function saveProviders(H, withStandIn) {
  const now = await H.lib.get("/api/v1/providers")
  const kept = now.providers
    .filter((p) => p.name !== PROVIDER)
    .map((p) => ({ name: p.name, settings: p.settings }))
  if (withStandIn) {
    const settings = { ...now.providers.find((p) => p.name === "fake").settings }
    kept.push({
      name: PROVIDER,
      is_new: true,
      settings: { ...settings, command: STAND_IN, cli: "claude", track_conversations: true },
    })
  }
  await H.lib.api("PUT", "/api/v1/providers", {
    providers: kept,
    default_provider: now.default_provider,
    version: now.version,
  })
}

async function restoreConfig(H) {
  const restored = H.lib.containerSh(
    `if [ -e ${BACKUP} ]; then cp ${BACKUP} ${CONFIG} && rm ${BACKUP} && echo restored; fi`,
  )
  if (!restored.trim()) return
  await H.lib.api("POST", "/api/v1/config/reload")
  await H.until(
    async () => !(await H.lib.get("/api/v1/providers")).providers.some((p) => p.name === PROVIDER),
    `the provider ${PROVIDER} to leave after the config was put back`,
    { timeout: 10000 },
  )
}

const agentNow = async (H) => (await H.lib.agents())[AGENT]

// Waits until dux holds the tab's conversation as used: the stand-in's report
// has reached dux and been taken, which the stand-in cannot say itself, since
// it only knows it sent the report. dux keeps that in the tab's conversation row.
async function untilConversationTaken(H, tabId, conversation) {
  await H.until(
    () =>
      H.lib
        .containerSh(
          `sqlite3 -readonly ${DUX_HOME}/sessions.sqlite3 "select used from tab_conversations where tab_id = '${tabId}' and provider = '${PROVIDER}' and conversation_id = '${conversation}'"`,
        )
        .trim() === "1",
    `dux to take the report of conversation ${conversation} for tab ${tabId}`,
    { timeout: 20000, gap: 200 },
  )
}

// Waits until the server remembers the agent's first tab as the one on screen,
// which is where a device that opens the agent next arrives: a page that shows
// the first tab has told the server so only after its request settles.
async function untilFirstTabIsRemembered(H) {
  await H.until(
    async () => {
      const agent = await agentNow(H)
      return !agent.last_focused_tab || agent.last_focused_tab === agent.tabs[0].id
    },
    `the server to remember the first tab of ${AGENT} as the one on screen`,
    { timeout: 5000 },
  )
}

// Waits for the tab `index` of the agent to hold the verdict `ending`.
async function waitForVerdict(H, index, ending) {
  return H.until(
    async () => {
      const verdict = (await agentNow(H))?.tabs[index]?.last_run_verdict
      return verdict?.ending === ending ? verdict : null
    },
    `tab ${index + 1} of ${AGENT} to end as ${ending}`,
    { timeout: 15000, gap: 200 },
  )
}

// An agent named `AGENT` whose one tab is stopped, its conversation not opened.
// Everything it changes is put back when the check ends: the provider and the
// config file, the stand-in and the agent with the folder dux made for it.
async function stopWithConversationGone(ctx, H) {
  ctx.after(async () => {
    H.lib.containerSh(`rm -f ${STAND_IN_FILES}`)
  })
  ctx.after(() => restoreConfig(H))
  H.lib.containerSh(`test -e ${BACKUP} || cp ${CONFIG} ${BACKUP}`)
  H.lib.containerSh(`rm -f ${STAND_IN_FILES}; install -m 0755 /fixtures/claude-gone ${STAND_IN}`)
  await saveProviders(H, true)
  await H.until(
    async () => (await H.lib.get("/api/v1/providers")).providers.some((p) => p.name === PROVIDER),
    `the provider ${PROVIDER} to be listed`,
  )

  ctx.after(async () => {
    const stray = await agentNow(H)
    if (stray) await H.lib.api("DELETE", `/api/v1/sessions/${stray.id}?force_connected=true`)
  })
  await H.lib.createAgent({ kind: "standalone_new_folder", name: AGENT, provider: PROVIDER })
  const first = await H.until(
    async () => {
      const tab = (await agentNow(H))?.tabs[0]
      return tab?.has_live_process ? tab : null
    },
    `${AGENT} to run`,
    { timeout: 20000, gap: 200 },
  )
  await untilConversationTaken(H, first.id, H.lib.containerSh(`cat ${STAND_IN}-last-id`).trim())
  const agent = await agentNow(H)
  const tabId = agent.tabs[0].id
  await H.lib.api("POST", `/api/v1/sessions/${agent.id}/kill`)
  await H.until(async () => !(await agentNow(H)).tabs[0].has_live_process, `${AGENT} to stop`)
  await H.lib.api("POST", `/api/v1/sessions/${agent.id}/tabs/${tabId}/start`)
  await waitForVerdict(H, 0, "conversation_missing")
  return { sessionId: agent.id, tabId }
}

// A second tab that shows the first tab's conversation, then the first tab asked
// to start: it finds its conversation open there and starts nothing.
async function blockedByAnotherTab(H, { sessionId, tabId }) {
  const conversation = H.lib.containerSh(`cat ${STAND_IN}-last-id`).trim()
  H.expect(conversation, "the stand-in should have left the id of the first tab's conversation; it left none")
  H.lib.containerSh(`printf %s '${conversation}' > ${STAND_IN}-reports-as`)
  const second = await H.lib.api("POST", `/api/v1/sessions/${sessionId}/tabs`, { provider: PROVIDER })
  await H.until(
    async () => (await agentNow(H))?.tabs.find((t) => t.id === second.tab_id)?.has_live_process,
    "the second tab to run",
    { timeout: 20000, gap: 200 },
  )
  await untilConversationTaken(H, second.tab_id, conversation)
  // The server refuses this start and keeps the reason as the tab's verdict.
  await H.lib.api("POST", `/api/v1/sessions/${sessionId}/tabs/${tabId}/start`).catch(() => {})
  await waitForVerdict(H, 0, "conversation_blocked")
}

// What the page shows of the card, read by what a person sees: the card's own
// text, each action's box and whether it is disabled, and the reason the actions
// are disabled with its box. The card is the nearest container that holds the
// actions and the details sentence, so words elsewhere on the page are not read
// as the card's. The tabs are the strip's, which lies outside the card.
async function readCard(page) {
  return page.evaluate((names) => {
    const box = (el) => {
      const r = el.getBoundingClientRect()
      return { x: r.x, y: r.y, width: r.width, height: r.height, right: r.right, bottom: r.bottom }
    }
    const shown = (el) => {
      const r = el.getBoundingClientRect()
      return r.width > 0 && r.height > 0
    }
    const found = [...document.querySelectorAll("button")].filter(
      (button) => names.includes(window.__checkNameOf(button)) && shown(button),
    )
    let card = found[0]?.parentElement ?? null
    while (card && !card.querySelector('[data-slot="not-running-details"]')) card = card.parentElement
    const buttons = {}
    for (const button of found) {
      if (!card?.contains(button)) continue
      buttons[window.__checkNameOf(button)] = {
        ...box(button),
        disabled: button.disabled || button.getAttribute("aria-disabled") === "true",
      }
    }
    const why = card?.querySelector('[data-slot="start-reason"]')
    return {
      buttons,
      text: card ? card.innerText.replace(/\s+/g, " ") : "",
      reason: why && shown(why) ? { ...box(why), text: why.innerText.replace(/\s+/g, " ") } : null,
      tabs: [...document.querySelectorAll('[role="tablist"] [role="tab"]')]
        .filter(shown)
        .map((t) => ({ name: window.__checkNameOf(t), selected: t.getAttribute("aria-selected") === "true" })),
    }
  }, ["Try again", "Start a new conversation", "Go to that tab", "Start session", "Start"])
}

// Opens the agent on `dev` and waits for the card to offer every action in
// `names`, then reads it.
async function showCard(H, dev, sessionId, names) {
  await H.goto(dev, H.agentHash(sessionId))
  return showCardOpen(H, dev, names)
}

// The same, on a page that already shows the agent. With `disabled`, it waits
// until those actions are disabled and the card gives its reason, which is when
// the page shows that another device drives the agent.
async function showCardOpen(H, dev, names, disabled = []) {
  await H.until(
    async () => {
      const card = await readCard(dev.page)
      if (!names.every((name) => card.buttons[name])) return null
      if (disabled.length && !(card.reason && disabled.every((name) => card.buttons[name].disabled))) return null
      return card
    },
    `the stopped tab's card to offer ${names.join(", ")}${disabled.length ? `, with ${disabled.join(" and ")} disabled and the reason shown` : ""}`,
    { timeout: 10000 },
  ).catch(async () =>
    H.fail(
      `${AGENT}'s card should offer ${names.join(", ")} on this ${dev.kind}; it offers ${JSON.stringify(Object.keys((await readCard(dev.page)).buttons))}`,
    ),
  )
  return readCard(dev.page)
}

// The actions stand in their order, side by side on a computer, tall enough for
// the device's pointer, and apart: the gap between two boxes is the larger of
// their gaps along either axis.
function expectLayout(H, dev, card, names) {
  const smallest = dev.phone ? 40 : 32
  for (const name of names) {
    const box = card.buttons[name]
    H.expect(
      box.height >= smallest,
      `on a ${dev.kind} "${name}" should be at least ${smallest}px tall; it is ${Math.round(box.height)}px`,
    )
  }
  for (let i = 0; i < names.length; i++) {
    for (let j = i + 1; j < names.length; j++) {
      const a = card.buttons[names[i]]
      const b = card.buttons[names[j]]
      const gap = Math.max(b.x - a.right, a.x - b.right, b.y - a.bottom, a.y - b.bottom)
      H.expect(
        gap >= 8,
        `on a ${dev.kind} "${names[i]}" and "${names[j]}" should stand at least 8px apart so a loose press cannot hit the wrong one; they are ${Math.round(gap)}px apart`,
      )
      H.expect(
        b.y >= a.bottom - 1 || (Math.abs(b.y - a.y) < 2 && b.x >= a.right),
        `on a ${dev.kind} "${names[j]}" should follow "${names[i]}", to its right or below it; it stands at ${Math.round(b.x)},${Math.round(b.y)} and "${names[i]}" at ${Math.round(a.x)},${Math.round(a.y)}`,
      )
      H.expect(
        dev.phone || Math.abs(b.y - a.y) < 2,
        `on a computer "${names[i]}" and "${names[j]}" should stand side by side; they are ${Math.round(Math.abs(b.y - a.y))}px apart in height`,
      )
    }
  }
}

// The reason the actions are disabled says why while a device is driving, and
// stands apart from them: at least 8px under the lowest edge of all the actions.
function expectReasonUnder(H, dev, card, names, driver) {
  H.expect(card.reason, `on a ${dev.kind} the card should say why its actions are disabled; it shows no reason`)
  H.expect(
    card.reason.text.includes(`This agent is active on ${driver}`),
    `on a ${dev.kind} the reason should name ${driver}; it reads "${card.reason.text}"`,
  )
  const lowest = Math.max(...names.map((name) => card.buttons[name].bottom))
  H.expect(
    card.reason.y >= lowest + 8,
    `on a ${dev.kind} the reason should stand at least 8px under the actions (their lowest edge is ${Math.round(lowest)}px); it starts at ${Math.round(card.reason.y)}px`,
  )
}

module.exports = {
  AGENT,
  PROVIDER,
  blockedByAnotherTab,
  expectLayout,
  expectReasonUnder,
  readCard,
  showCard,
  showCardOpen,
  stopWithConversationGone,
  untilFirstTabIsRemembered,
}
