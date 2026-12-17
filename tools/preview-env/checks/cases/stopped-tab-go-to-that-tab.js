// A stopped tab whose conversation another tab has open: the card names that
// tab's agent and offers Go to that tab beside Try again and Start a new
// conversation. Go to that tab shows the other tab and changes nothing; while
// another device drives the agent, the two that start something are disabled
// with the reason and Go to that tab stays enabled.
const S = require("../stoppedTabs.js")

const ACTIONS = ["Try again", "Start a new conversation", "Go to that tab"]
const SENTENCE = new RegExp(
  `This conversation is open in a tab of ${S.AGENT}\\. Close it there first, or start a new conversation here\\.`,
)
const FIRST_TAB = `^${S.PROVIDER}$`
const SECOND_TAB = `^${S.PROVIDER} 2$`
const OTHER = "Firefox on Windows"

async function selectedTab(page) {
  return (await S.readCard(page)).tabs.find((t) => t.selected)?.name
}

module.exports = {
  protects:
    "A stopped tab whose conversation another tab has open offers Go to that tab beside Try again and Start a new conversation, apart from each other and at least 32px tall on a computer and 40px on a phone; Go to that tab shows the other tab, and while another device drives the agent, on a computer and at phone width, the two that start something are disabled, with the reason under all three, and Go to that tab is not.",
  async run(ctx, H) {
    const where = await S.stopWithConversationGone(ctx, H)
    await S.blockedByAnotherTab(H, where)

    for (const kind of ["computer", "phone"]) {
      const dev = await H.device(ctx, kind)
      const card = await S.showCard(H, dev, where.sessionId, ACTIONS)
      H.expect(
        SENTENCE.test(card.text),
        `on a ${kind} the card should say the conversation is open in a tab of ${S.AGENT}; the page reads "${card.text.slice(-500)}"`,
      )
      for (const name of ACTIONS) {
        H.expect(!card.buttons[name].disabled, `on a ${kind} "${name}" should be enabled; it is disabled`)
      }
      S.expectLayout(H, dev, card, ACTIONS)
      H.expect(
        (await selectedTab(dev.page)) === S.PROVIDER,
        `on a ${kind} the first tab should be the one showing the card; the selected tab is "${await selectedTab(dev.page)}"`,
      )

      await H.press(dev, { name: "^Go to that tab$", selector: "button" })
      await H.until(
        async () => {
          const now = await S.readCard(dev.page)
          return now.tabs.find((t) => t.selected)?.name === `${S.PROVIDER} 2` && !now.buttons["Try again"]
        },
        `"Go to that tab" on a ${kind} to show the second tab`,
        { timeout: 4000 },
      ).catch(async () =>
        H.fail(
          `pressing "Go to that tab" on a ${kind} should select the second tab and leave the card; the selected tab is "${await selectedTab(dev.page)}"`,
        ),
      )
      // The agent remembers its selected tab for every device, so the next one
      // arrives where this one left it unless it is put back.
      await H.press(dev, { name: FIRST_TAB, selector: '[role="tab"]' })
      await H.until(async () => (await selectedTab(dev.page)) === S.PROVIDER, `the first tab to be selected again on the ${kind}`)
      await S.untilFirstTabIsRemembered(H)
    }

    // Another device takes the agent over from the second tab; the computer that
    // drove it and a phone that has been looking at the first tab keep the card
    // but can no longer start anything. The phone opens the card before anything
    // is driven, so it never attaches to the second tab.
    const phone = await H.device(ctx, "phone")
    await S.showCard(H, phone, where.sessionId, ACTIONS)
    const first = await H.device(ctx, "computer")
    await H.goto(first, H.agentHash(where.sessionId))
    await H.press(first, { name: SECOND_TAB, selector: '[role="tab"]' })
    await H.drive(first)
    const second = await H.device(ctx, "computer", { userAgent: H.OTHER_DEVICE_UA })
    await H.goto(second, H.agentHash(where.sessionId))
    await H.press(second, { name: SECOND_TAB, selector: '[role="tab"]' })
    await H.takeOver(second)
    await H.press(first, { name: FIRST_TAB, selector: '[role="tab"]' })
    for (const dev of [first, phone]) {
      const card = await S.showCardOpen(H, dev, ACTIONS, ["Try again", "Start a new conversation"])
      for (const name of ["Try again", "Start a new conversation"]) {
        H.expect(
          card.buttons[name].disabled,
          `on a ${dev.kind} with ${OTHER} driving the agent, "${name}" should be disabled; it is enabled`,
        )
      }
      H.expect(
        !card.buttons["Go to that tab"].disabled,
        `on a ${dev.kind} with ${OTHER} driving the agent, "Go to that tab" only moves the view and should stay enabled; it is disabled`,
      )
      S.expectLayout(H, dev, card, ACTIONS)
      S.expectReasonUnder(H, dev, card, ACTIONS, OTHER)
    }
  },
}
