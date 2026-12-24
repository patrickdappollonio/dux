// The force-stop confirmation the close binding opens on a terminal that is
// already closing, with Cancel focused.
module.exports = async ({ palette, sendKeys, sendText, sleep, waitFor }) => {
  await palette("new-standalone-terminal")
  await waitFor("Launched a standalone terminal", 15000)
  sendKeys("Enter")
  await sleep(1000)
  // The marker the shell prints once it ignores the signals is spelled apart
  // on the typed line, so only the shell's own output matches it.
  sendText("trap '' HUP TERM INT; echo SIGNALS-IGN''ORED")
  sendKeys("Enter")
  await waitFor("SIGNALS-IGNORED", 15000)
  // The interactive-exit chord hands the keys back to dux before the palette opens.
  sendKeys("C-\\")
  await sleep(600)
  await palette("close-terminal")
  await waitFor("Close Terminal", 15000)
  // Cancel has the focus; the confirm is one step over.
  sendKeys("Tab")
  sendKeys("Enter")
  await waitFor("Closing", 15000)
  await sleep(1000)
  await palette("close-terminal")
  await waitFor("Force-Stop Terminal", 15000)
  await sleep(800)
}

module.exports.expectText = ["Force-Stop Terminal", "Force-stop"]

module.exports.file = "tui-force-stop-closing.png"
module.exports.cols = 160
module.exports.rows = 45
module.exports.theme = "dux_dark"
module.exports.fixture = "steady"
