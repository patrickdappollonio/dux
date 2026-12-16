// A stopped tab whose conversation is no longer there: the card with the CLI's own
// last lines, Try again, and Start a new conversation. A provider that names Claude as
// its CLI runs a stand-in that ends the way Claude does when a reopen finds no
// transcript; the agent, the provider and the stand-in are the scene's own, and are
// taken away after the shutter.
const {
  agents,
  api,
  boxOf,
  clearToasts,
  containerSh,
  createAgent,
  expectNoCover,
  expectVisibleText,
  get,
  goto,
  project,
  sleep,
  takeOver,
} = require("../lib.js")

const NAME = "stale-session"
const PROVIDER = "claude-alt"
const STAND_IN = "/data/claude-gone"
const PROJECT_PATH = "/repos/demo-api"
const WORKTREE = `/data/dux/worktrees/demo-api/${NAME}`

// The provider set as dux reports it, written back whole with or without the scene's one.
async function saveProviders(withScene) {
  const now = await get("/api/v1/providers")
  const kept = now.providers
    .filter((p) => p.name !== PROVIDER)
    .map((p) => ({ name: p.name, settings: p.settings }))
  if (withScene) {
    const settings = { ...now.providers.find((p) => p.name === "fake").settings }
    kept.push({
      name: PROVIDER,
      is_new: true,
      settings: { ...settings, command: STAND_IN, cli: "claude", track_conversations: true },
    })
  }
  await api("PUT", "/api/v1/providers", {
    providers: kept,
    default_provider: now.default_provider,
    version: now.version,
  })
  await sleep(1500)
}

async function removeScratch() {
  const failures = []
  const step = async (what, run) => {
    try {
      await run()
    } catch (error) {
      failures.push(`${what}: ${error.message}`)
    }
  }
  const demo = await project(PROJECT_PATH)
  await step("deleting the agent", async () => {
    const stray = (await agents())[NAME]
    if (stray) {
      await api("DELETE", `/api/v1/sessions/${stray.id}?delete_worktree=true&force_connected=true`)
      await sleep(2000)
    }
  })
  await step("deleting the worktree", async () => {
    if (containerSh(`[ -e '${WORKTREE}' ] && echo yes || echo no`).trim() === "yes") {
      await api("DELETE", `/api/v1/projects/${demo.id}/worktrees?path=${encodeURIComponent(WORKTREE)}&delete_branch=true`)
      await sleep(1500)
    }
  })
  await step("removing the provider", async () => {
    const now = await get("/api/v1/providers")
    if (now.providers.some((p) => p.name === PROVIDER)) await saveProviders(false)
  })
  await step("removing the stand-in", async () => {
    containerSh(`rm -f ${STAND_IN}`)
  })
  if (failures.length) throw new Error(`cleaning up after ${NAME} failed: ${failures.join("; ")}`)
}

module.exports = {
  file: "stopped-tab-conversation-gone.png",
  viewport: "desktop",
  async shoot(page, { after }) {
    after(removeScratch)
    await removeScratch()
    containerSh(`install -m 0755 /fixtures/claude-gone ${STAND_IN}`)
    await saveProviders(true)
    const demo = await project(PROJECT_PATH)
    await createAgent({
      kind: "new",
      project_id: demo.id,
      name: NAME,
      copy_uncommitted_changes: false,
    })
    let made
    for (let i = 0; i < 30 && !made; i++) {
      made = (await agents())[NAME]
      if (!made) await sleep(500)
    }
    if (!made) throw new Error(`the agent ${NAME} never appeared`)
    // The create runs the project's own provider; the tab is pointed at the scene's and
    // started, so it has a conversation of that CLI. Then it is stopped and started again:
    // the second start reopens that conversation, and the stand-in says it is gone.
    await sleep(2000)
    await api("POST", `/api/v1/sessions/${made.id}/kill`)
    await sleep(1500)
    const tabId = (await agents())[NAME].tabs[0].id
    await api("PATCH", `/api/v1/sessions/${made.id}/tabs/${tabId}`, { provider: PROVIDER })
    await api("POST", `/api/v1/sessions/${made.id}/tabs/${tabId}/start`)
    await sleep(6000)
    await api("POST", `/api/v1/sessions/${made.id}/kill`)
    await sleep(1500)
    await api("POST", `/api/v1/sessions/${made.id}/tabs/${tabId}/start`)
    let verdict = null
    for (let i = 0; i < 30 && verdict !== "conversation_missing"; i++) {
      await sleep(500)
      verdict = (await agents())[NAME].tabs[0].last_run_verdict?.ending ?? null
    }
    if (verdict !== "conversation_missing") {
      throw new Error(`the tab of ${NAME} ended as ${JSON.stringify(verdict)}, not as a conversation that is gone`)
    }
    await goto(page, `#/agent/${made.id}`)
    await takeOver(page)
    await page.mouse.move(4, 4)
    await clearToasts(page)
    await sleep(800)
    await expectNoCover(page)
    await expectVisibleText(page, "No conversation found", { what: "the CLI's own last line" })
    await expectVisibleText(page, "Try again", { selector: "button", what: "the retry button" })
    await expectVisibleText(page, "Start a new conversation", { selector: "button", what: "the new-conversation button" })
    // The card itself, with air around it.
    await page.evaluate(() => {
      const button = [...document.querySelectorAll("button")].find((b) => b.textContent.trim() === "Try again")
      button?.closest(".my-auto")?.setAttribute("data-shoot", "card")
    })
    return await boxOf(page, ["[data-shoot=card]"], 40)
  },
}
