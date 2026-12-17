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
  // The stand-in's report, which makes dux count the conversation as used, is
  // out once it leaves its marker.
  await H.until(
    async () => {
      const tab = (await agentNow(H))?.tabs[0]
      const reported = H.lib.containerSh(`test -e ${STAND_IN}-reported && echo yes || echo no`).trim() === "yes"
      return tab?.has_live_process && reported
    },
    `${AGENT} to run and report its conversation`,
    { timeout: 20000, gap: 200 },
  )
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
  H.lib.containerSh(`printf %s '${conversation}' > ${STAND_IN}-reports-as; rm -f ${STAND_IN}-reported`)
  const second = await H.lib.api("POST", `/api/v1/sessions/${sessionId}/tabs`, { provider: PROVIDER })
  await H.until(
    async () => {
      const tab = (await agentNow(H))?.tabs.find((t) => t.id === second.tab_id)
      const reported = H.lib.containerSh(`test -e ${STAND_IN}-reported && echo yes || echo no`).trim() === "yes"
      return tab?.has_live_process && reported
    },
    "the second tab to run and report the first tab's conversation",
    { timeout: 20000, gap: 200 },
  )
  // The server refuses this start and keeps the reason as the tab's verdict.
  await H.lib.api("POST", `/api/v1/sessions/${sessionId}/tabs/${tabId}/start`).catch(() => {})
  await waitForVerdict(H, 0, "conversation_blocked")
  return { secondTabId: second.tab_id }
}

// What the page shows of the card, read by what a person sees: the visible
// text, and each action's box and whether it is disabled.
async function readCard(page) {
  return page.evaluate((names) => {
    const shown = (el) => {
      const r = el.getBoundingClientRect()
      return r.width > 0 && r.height > 0
    }
    const buttons = {}
    for (const button of document.querySelectorAll("button")) {
      const name = window.__checkNameOf(button)
      if (!names.includes(name) || !shown(button)) continue
      const r = button.getBoundingClientRect()
      buttons[name] = {
        x: r.x,
        y: r.y,
        width: r.width,
        height: r.height,
        right: r.right,
        bottom: r.bottom,
        disabled: button.disabled || button.getAttribute("aria-disabled") === "true",
      }
    }
    const pane = document.querySelector('[data-testid="terminal-pane"]') || document.body
    return {
      buttons,
      text: document.body.innerText.replace(/\s+/g, " "),
      pane: Boolean(pane),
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

// The same, on a page that already shows the agent.
async function showCardOpen(H, dev, names) {
  await H.until(
    async () => {
      const card = await readCard(dev.page)
      return names.every((name) => card.buttons[name]) ? card : null
    },
    `the stopped tab's card to offer ${names.join(", ")}`,
    { timeout: 10000 },
  ).catch(async () =>
    H.fail(
      `${AGENT}'s card should offer ${names.join(", ")} on this ${dev.kind}; it offers ${JSON.stringify(Object.keys((await readCard(dev.page)).buttons))}`,
    ),
  )
  return readCard(dev.page)
}

// The actions are enabled where they should be, tall enough for the device's
// pointer, and apart: the gap between two boxes is the larger of their gaps along
// either axis.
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
    }
  }
}

module.exports = {
  AGENT,
  PROVIDER,
  blockedByAnotherTab,
  expectLayout,
  readCard,
  showCard,
  showCardOpen,
  stopWithConversationGone,
}
