// The editor's own player on a video in an agent's worktree: the picture, paused
// part-way through and ready to play, the control bar under it, and the length
// and picture size in the status bar.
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
// Six seconds of coloured squares moving over a gradient, 640 by 360, in VP9 and
// Opus: formats every Chromium build plays.
const VIDEO = "media/shapes.webm"

module.exports = {
  file: "editor-media-player.png",
  viewport: "desktop",
  async shoot(page, { after }) {
    const by = await agents()
    // Out again once the picture is taken, so no later scene counts it among the
    // agent's changes; taking it out sooner would close the file under the shot.
    after(() => containerSh(`rm -rf ${WORKTREE}/media`))
    containerSh(`mkdir -p ${WORKTREE}/media && cp /fixtures/shapes.webm ${WORKTREE}/${VIDEO}`)
    await goto(
      page,
      `#/editor/agent/${by["add-rate-limits"].id}/file/${encodeURIComponent(VIDEO)}`,
    )
    await page.waitForFunction(
      () => {
        const video = document.querySelector("video")
        return video !== null && video.readyState >= 1 && video.videoWidth > 0
      },
      { timeout: 15000 },
    )
    await clearToasts(page)
    // Part-way through, so the scrubber shows what has played and the squares
    // are apart; paused, so the picture holds still while the shutter is open.
    await page.evaluate(() => {
      const video = document.querySelector("video")
      if (video) video.currentTime = 2.5
    })
    await page.waitForFunction(
      () => {
        const video = document.querySelector("video")
        return video !== null && !video.seeking && video.readyState >= 2
      },
      { timeout: 15000 },
    )
    await sleep(800)
    // The player rather than the text editor or a binary refusal: the picture,
    // its scrubber, Play and Full screen, and the length and size in the status bar.
    await expectVisible(page, "video", "the video's picture")
    await expectVisible(page, '[role="slider"][aria-label="Seek"]', "the player's scrubber")
    await expectVisible(page, 'button[aria-label="Play"]', "the player's Play button")
    await expectVisible(page, 'button[aria-label="Full screen"]', "the player's Full screen button")
    await expectVisibleText(page, "0:06", { what: "the video's length" })
    await expectVisibleText(page, "640 × 360", { what: "the video's picture size" })
    return { x: 0, y: 0, ...DESKTOP }
  },
}
