// A standalone terminal row with three tabs selected: the list keeps one row
// for them with its tab count, and the strip over the terminal numbers the tabs.
module.exports = async ({ palette, sleep, waitFor }) => {
  await palette("new-standalone-terminal")
  await waitFor("Launched a standalone terminal", 15000)
  await palette("add-terminal-tab")
  await palette("add-terminal-tab")
  await waitFor("3 tabs", 15000)
  await sleep(1500)
}

// The strip's third pill and the row's count.
module.exports.expectText = ["3 tabs", "terminal 3"]

module.exports.file = "tui-terminal-row-tabs.png"
module.exports.cols = 160
module.exports.rows = 45
module.exports.theme = "dux_dark"
module.exports.fixture = "steady"
