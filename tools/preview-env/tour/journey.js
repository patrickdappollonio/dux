// The home page's tour of the terminal UI. Four agents are set up off the record,
// then the recording shows two at work, one finished, and one that comes to need
// the person, who moves to it, answers it, and opens one of the files it changed.
// Every agent runs fake-agent.sh's "tour" fixture, which picks its part by name.
const fs = require("fs")

// The fake provider's cues: one starts the first agent's work, one makes the
// last agent ask its question.
const GO = "/tmp/dux-tour-go"
const ASK = "/tmp/dux-tour-ask"

// The status line is the screen's last row; setup leaves sentences queued there,
// and the tour starts only once they have all gone.
const statusLineQuiet = (text) => {
  const rows = text.replace(/\n$/, "").split("\n")
  return !/[A-Za-z]{3}/.test(rows[rows.length - 1])
}

// Typed a character at a time, at about the pace of a person.
async function typeSlowly(sendText, sleep, text) {
  for (const character of text) {
    sendText(character)
    await sleep(character === " " ? 110 : 75)
  }
}

module.exports = async ({
  createAgent,
  selectAgent,
  sendKeys,
  sendText,
  sleep,
  waitFor,
  waitUntil,
  captureText,
  startRecording,
  stopRecording,
  markPoster,
}) => {
  await createAgent(0, "retry-budget")
  await createAgent(0, "cache-warmup")
  await createAgent(1, "dark-mode")
  await createAgent(1, "login-redirect")
  await selectAgent("retry-budget")
  await waitFor("add a bounded retry", 20000)
  await waitUntil(statusLineQuiet, "the status line to clear", 60000)

  startRecording()
  await sleep(700)
  fs.writeFileSync(GO, "")
  await waitFor("cargo test retry", 15000)
  await sleep(1500)
  fs.writeFileSync(ASK, "")
  await waitFor("Needs you", 15000)
  await sleep(1200)
  markPoster()
  await sleep(1800)

  // One row at a time and the short way round, so the move reads as a person's.
  const rowOf = (name) => captureText().split("\n").findIndex((line) => line.includes(` ${name} `))
  const key = rowOf("login-redirect") < rowOf("retry-budget") ? "Up" : "Down"
  for (let step = 0; step < 8 && !captureText().includes("agent: login-redirect"); step++) {
    sendKeys(key)
    await sleep(450)
  }
  await waitFor("agent: login-redirect", 5000)
  await sleep(1200)
  sendKeys("Enter")
  await sleep(500)
  await typeSlowly(sendText, sleep, "yes, run it")
  await sleep(400)
  sendKeys("Enter")
  await waitFor("One lookup per login now", 20000)
  await sleep(1500)

  // On to the Changes pane and the first file's diff in the center pane.
  sendKeys("Tab")
  await sleep(900)
  sendKeys("Enter")
  await sleep(3500)
  stopRecording()
}

// The still has to show the moment the tour is about.
module.exports.expectText = ["Needs you", "retry-budget", "login-redirect", "dark-mode"]

module.exports.fixture = "tour"
module.exports.config = (text) =>
  text
    .replace(/^provider = "fake"$/m, 'provider = "demo"')
    .replace("[providers.fake]", "[providers.demo]")
