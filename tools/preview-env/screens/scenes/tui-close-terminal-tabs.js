// The confirmation for closing every tab of a standalone terminal, with a
// program still running in the third tab, so the dialog names it and says it
// will be killed.
module.exports = async ({ palette, sendKeys, sendText, sleep, waitFor }) => {
  await palette("new-standalone-terminal")
  await waitFor("Launched a standalone terminal", 15000)
  await palette("add-terminal-tab")
  await palette("add-terminal-tab")
  await waitFor("3 tabs", 15000)
  // The new tab is the active one. Typing into it starts the program; the
  // interactive-exit chord hands the keys back to dux before the palette opens.
  sendKeys("Enter")
  await sleep(1000)
  sendText("sleep 300")
  sendKeys("Enter")
  await sleep(1500)
  sendKeys("C-\\")
  await sleep(600)
  await palette("close-terminal-tabs")
  await waitFor("Close all 3 tabs", 15000)
  await sleep(800)
}

// The dialog's question, the running program and the confirming button.
module.exports.expectText = ["Close Terminal Tabs", "Close all 3 tabs of", "sleep", "Close 3 tabs"]

module.exports.file = "tui-close-terminal-tabs.png"
module.exports.cols = 160
module.exports.rows = 45
module.exports.theme = "dux_dark"
module.exports.fixture = "steady"
