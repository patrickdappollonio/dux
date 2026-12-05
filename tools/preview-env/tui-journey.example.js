module.exports = async ({ createAgent, waitFor }) => {
  await createAgent(1, "polished-dawn")
  await waitFor("demo-web")
  await waitFor("polished-dawn")
}

// What the captured screen has to say, or the capture is refused: a journey that
// ends on the wrong screen still captures a valid grid of it.
module.exports.expectText = ["demo-web", "polished-dawn"]
