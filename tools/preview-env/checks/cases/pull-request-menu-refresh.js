// The pull request menu offers "Refresh pull request information": on a
// computer from the banner's all-pull-requests menu, and on a phone from the
// header chip, which opens that menu even when the agent has one pull request.
const AGENT = "fix-login-redirect"
const LONE_AGENT = "polish-onboarding"
const REFRESH = "^Refresh pull request information$"

// The POSTs to the refresh route the page sends from now on, with the status
// each was answered with.
function watchRefreshes(page) {
  const sent = []
  page.on("response", (response) => {
    const request = response.request()
    if (request.method() === "POST" && /\/pull-requests\/refresh$/.test(new URL(request.url()).pathname)) {
      sent.push(response.status())
    }
  })
  return sent
}

async function pressRefresh(H, dev, sent, where) {
  await H.press(dev, { name: REFRESH, selector: "[role=menuitem]" })
  await H.until(() => (sent.length > 0 ? sent : null), `the refresh request to go out from ${where}`)
  H.expect(sent.length === 1 && sent[0] === 200, `pressing Refresh pull request information in ${where} should send one refresh request answered 200; it sent ${JSON.stringify(sent)}`)
}

module.exports = {
  protects:
    "The pull request menu offers Refresh pull request information, which sends the refresh, from the banner's menu on a computer and from the header chip on a phone, where that chip opens the menu even with one pull request.",
  async run(ctx, H) {
    const id = await H.agentId(AGENT)

    const desk = await H.device(ctx, "computer")
    const deskSent = watchRefreshes(desk.page)
    await H.goto(desk, H.agentHash(id))
    await H.drive(desk)
    await H.press(desk, { name: "^All pull requests$", selector: "button" })
    await H.waitFor(
      desk.page,
      () => [...document.querySelectorAll('[role="menuitem"]')].some((m) => /^Pull requests…$/.test(m.textContent.trim())),
      "the banner's pull request menu to open",
    )
    await pressRefresh(H, desk, deskSent, "the banner's menu on a computer")

    // A phone with one pull request: a quiet agent gets one attached by hand, and
    // it is detached afterwards, registered before the attach.
    const lone = await H.agentId(LONE_AGENT)
    const key = { host: "github.com", owner_repo: "acme/infra", number: 77 }
    ctx.after(() => H.lib.api("POST", `/api/v1/sessions/${lone}/pull-requests/detach`, key).catch(() => {}))
    await H.lib.api("POST", `/api/v1/sessions/${lone}/pull-requests`, { pr: "acme/infra#77" })
    await H.until(
      async () => ((await H.lib.get("/api/v1/sessions")).find((s) => s.id === lone).prs || []).length === 1 || null,
      `${LONE_AGENT} to show its one attached pull request`,
    )

    const phone = await H.device(ctx, "phone")
    const phoneSent = watchRefreshes(phone.page)
    await H.goto(phone, H.agentHash(lone))
    await H.drive(phone)
    await H.press(phone, { name: "^Pull request #77", selector: "button" })
    const items = await H.waitFor(
      phone.page,
      () => {
        const names = [...document.querySelectorAll('[role="menuitem"]')].map((m) => m.textContent.replace(/\s+/g, " ").trim())
        return names.length > 0 ? names : null
      },
      "the chip's menu to open",
    )
    H.expect(
      items.filter((n) => /#\d+/.test(n)).length === 1,
      `with one pull request shown, the chip's menu should list exactly that one; it lists ${JSON.stringify(items)}`,
    )
    await pressRefresh(H, phone, phoneSent, "the header chip's menu on a phone with one pull request")
  },
}
