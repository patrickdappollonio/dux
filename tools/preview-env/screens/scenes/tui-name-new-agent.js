// The naming step on an empty workspace, so the dialog is the only thing on
// screen. The generated pet name is random, so this capture's text changes.
module.exports = async ({ sendKeys, sleep, waitFor }) => {
  sendKeys("n")
  await waitFor("New agent in project")
  sendKeys("Enter")
  await waitFor("Name New Agent", 20000)
  await sleep(1000)
}

// The pet-name box is off by default and this shot is of it on; ticking it
// through the dialog would leave the focus ring on the checkbox, not the field.
module.exports.config = (text) =>
  text.replace(
    /^enable_randomized_pet_name_by_default = false$/m,
    "enable_randomized_pet_name_by_default = true",
  )

module.exports.expectText = ["Name New Agent"]

module.exports.file = "tui-name-new-agent.png"
module.exports.cols = 160
module.exports.rows = 30
module.exports.theme = "dux_dark"
module.exports.fixture = "steady"
