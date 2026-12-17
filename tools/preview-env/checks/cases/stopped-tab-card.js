// A stopped tab whose conversation did not open: the card says so, and offers Try
// again and Start a new conversation, each pressable and apart from the other.
const S = require("../stoppedTabs.js")

const ACTIONS = ["Try again", "Start a new conversation"]
const SENTENCE =
  /This tab’s conversation could not be reopened .+: the CLI says it does not exist\. dux kept it and started nothing; try again, or start a new conversation\./

// Where a press of each action goes: the request it sends.
const SENDS = {
  "Try again": /\/tabs\/[^/]+\/start$/,
  "Start a new conversation": /\/tabs\/[^/]+\/new-conversation$/,
}

// Every POST the page sends is recorded, and one a press of these actions sends
// is refused before it leaves, so the tab stays as it is.
async function watchStarts(dev) {
  const sent = []
  await dev.page.setRequestInterception(true)
  dev.page.on("request", (request) => {
    const url = new URL(request.url()).pathname
    if (request.method() === "POST" && Object.values(SENDS).some((re) => re.test(url))) {
      sent.push(url)
      return request.abort()
    }
    request.continue()
  })
  return sent
}

module.exports = {
  protects:
    "A stopped tab whose conversation did not open shows its sentence with Try again and Start a new conversation, each pressable, at least 32px tall on a computer and 40px on a phone, and apart from each other, on a computer and at phone width.",
  async run(ctx, H) {
    const { sessionId, tabId } = await S.stopWithConversationGone(ctx, H)
    for (const kind of ["computer", "phone"]) {
      const dev = await H.device(ctx, kind)
      const sent = await watchStarts(dev)
      const card = await S.showCard(H, dev, sessionId, ACTIONS)
      H.expect(
        SENTENCE.test(card.text),
        `on a ${kind} the card should say the tab's conversation could not be reopened and dux started nothing; the page reads "${card.text.slice(-500)}"`,
      )
      H.expect(
        !card.buttons["Go to that tab"],
        `on a ${kind} no other tab has this conversation, so the card should not offer "Go to that tab"; it does`,
      )
      for (const name of ACTIONS) {
        H.expect(!card.buttons[name].disabled, `on a ${kind} "${name}" should be enabled; it is disabled`)
      }
      S.expectLayout(H, dev, card, ACTIONS)

      for (const name of ACTIONS) {
        const before = sent.length
        await H.press(dev, { name: `^${name}$`, selector: "button" })
        await H.until(() => sent.length > before, `a press of "${name}" on a ${kind} to send its request`, {
          timeout: 3000,
        }).catch(() => H.fail(`pressing "${name}" on a ${kind} should send a request to the tab; none was sent`))
        const path = sent[sent.length - 1]
        H.expect(
          SENDS[name].test(path) && path.includes(tabId),
          `pressing "${name}" on a ${kind} should send ${SENDS[name]} for tab ${tabId}; it sent ${path}`,
        )
        await H.dismissOwnToasts(dev, `the refusal of "${name}"`)
      }
    }
  },
}
