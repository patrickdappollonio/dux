// The header's serving crumb: the standing signal that this process is running
// a listener, port and all.
module.exports = async ({ createAgent, palette, sleep, waitFor }) => {
  await createAgent(0, "retry-budget")
  await palette("start-background-server")
  await waitFor("serving", 20000)
  // The pane is a live stream, so this waits long enough to read as a session and
  // short enough to fit.
  await sleep(4000)
}

// The crumb reports the port dux bound; config sets it, since no journey keypress can.
module.exports.config = (text) => text.replace(/^port = \d+$/m, "port = 3890")

module.exports.expectText = ["3890", "retry-budget"]

module.exports.file = "tui-serving-crumb.png"
module.exports.cols = 160
module.exports.rows = 45
module.exports.theme = "dux_dark"
module.exports.fixture = "working"
