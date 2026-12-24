// The editor's own player on a song in an agent's worktree: no picture, the file's
// name above the control bar, part-way through, with the length in the status bar.
const {
  DESKTOP,
  agents,
  clearToasts,
  containerSh,
  expectVisible,
  expectVisibleText,
  goto,
  sleep,
} = require("../lib.js")

const WORKTREE = "/data/dux/worktrees/demo-api/add-rate-limits"
const SONG = "media/theme.wav"

// A plain 16-bit mono WAV of two soft alternating tones: the browser plays it with
// no codec of its own, and its header states its exact length.
function wav(seconds, rate = 4000) {
  const samples = seconds * rate
  const data = Buffer.alloc(samples * 2)
  for (let i = 0; i < samples; i += 1) {
    const hz = Math.floor(i / rate) % 2 === 0 ? 440 : 660
    data.writeInt16LE(Math.round(Math.sin((2 * Math.PI * hz * i) / rate) * 3000), i * 2)
  }
  const header = Buffer.alloc(44)
  header.write("RIFF", 0)
  header.writeUInt32LE(36 + data.length, 4)
  header.write("WAVEfmt ", 8)
  header.writeUInt32LE(16, 16)
  header.writeUInt16LE(1, 20)
  header.writeUInt16LE(1, 22)
  header.writeUInt32LE(rate, 24)
  header.writeUInt32LE(rate * 2, 28)
  header.writeUInt16LE(2, 32)
  header.writeUInt16LE(16, 34)
  header.write("data", 36)
  header.writeUInt32LE(data.length, 40)
  return Buffer.concat([header, data])
}

module.exports = {
  file: "editor-media-player-audio.png",
  viewport: "desktop",
  async shoot(page, { after }) {
    const by = await agents()
    // Out again once the picture is taken, so no later scene counts it among the
    // agent's changes; taking it out sooner would close the file under the shot.
    after(() => containerSh(`rm -rf ${WORKTREE}/media`))
    // In pieces: one argument to the container's shell holds at most 128 KiB.
    const encoded = wav(84).toString("base64")
    containerSh(`mkdir -p ${WORKTREE}/media && : > /tmp/theme.b64`)
    for (let at = 0; at < encoded.length; at += 64 * 1024) {
      containerSh(`printf '%s' '${encoded.slice(at, at + 64 * 1024)}' >> /tmp/theme.b64`)
    }
    containerSh(`base64 -d /tmp/theme.b64 > ${WORKTREE}/${SONG} && rm /tmp/theme.b64`)
    await goto(
      page,
      `#/editor/agent/${by["add-rate-limits"].id}/file/${encodeURIComponent(SONG)}`,
    )
    await sleep(3000)
    await clearToasts(page)
    // Part-way through, so the scrubber shows what has played; paused, so
    // nothing moves while the shutter is open.
    await page.evaluate(() => {
      const song = document.querySelector("audio")
      if (song) song.currentTime = 31
    })
    await sleep(800)
    // The player rather than the text editor or a binary refusal: its name,
    // its scrubber and its Play button, and the length in the status bar.
    await expectVisibleText(page, "theme.wav", { what: "the song's name in the player" })
    await expectVisible(page, '[role="slider"][aria-label="Seek"]', "the player's scrubber")
    await expectVisible(page, 'button[aria-label="Play"]', "the player's Play button")
    await expectVisibleText(page, "1:24", { what: "the song's length" })
    return { x: 0, y: 0, ...DESKTOP }
  },
}
