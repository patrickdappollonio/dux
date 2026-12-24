// A video opened in the editor plays in dux's own player: it opens paused on its
// first picture, plays and pauses from the bar, jumps where the scrubber is
// clicked, names the time under the pointer, its bar's controls share one height,
// and Full screen shows the player itself across the screen and leaves again.

const AGENT = "fix-login-redirect"
const WORKTREE = "/data/dux/worktrees/demo-api/fix-login-redirect"
// The screenshot scenes' six-second VP9 and Opus clip, 640 by 360. Named for the
// checks, so a run that never got to remove it finds it and takes it out.
const FILE = "checks-media-shapes.webm"

const video = () => {
  const v = document.querySelector("video")
  return v === null
    ? null
    : { paused: v.paused, time: v.currentTime, ready: v.readyState, width: v.videoWidth, controls: v.hasAttribute("controls") }
}

module.exports = {
  protects:
    "A video opened in the editor plays in dux's own player: it opens paused on its picture with no browser controls, Play plays it and Pause holds it, a click on the scrubber jumps there, pointing at the scrubber shows the time there in a tooltip, and the bar's buttons and volume slider share one height, and Full screen puts the player itself in the browser's full-screen mode and Exit full screen leaves it with the focus back on Full screen.",
  async run(ctx, H) {
    const agent = await H.agentId(AGENT)
    ctx.after(() => H.lib.containerSh(`rm -f ${WORKTREE}/${FILE}`))
    H.lib.containerSh(`cp /fixtures/shapes.webm ${WORKTREE}/${FILE}`)

    const dev = await H.device(ctx, "computer")
    await H.goto(dev, "")
    await H.openEditor(dev, agent)
    await H.press(dev, { name: `^${FILE.replace(/\./g, "\\.")}$`, selector: "button" })
    await H.waitFor(
      dev.page,
      () => {
        const v = document.querySelector("video")
        return v !== null && v.readyState >= 2 && v.videoWidth > 0 ? true : { seen: v === null ? "no video element" : `readyState ${v.readyState}, width ${v.videoWidth}` }
      },
      "the video to open in the player with its picture decoded",
      { timeout: 15000 },
    )
    const opened = await dev.page.evaluate(video)
    H.expect(opened.paused, `the video should open paused; it is playing at ${opened.time.toFixed(2)}s`)
    H.expect(!opened.controls, "the video should carry dux's bar and not the browser's own controls; it has the controls attribute")

    // The bar's controls side by side: Play, Mute, the volume slider, the speed and full screen.
    const heights = await dev.page.evaluate(() => {
      const box = (el) => (el === null ? null : Math.round(el.getBoundingClientRect().height))
      return {
        play: box(document.querySelector('button[aria-label="Play"]')),
        mute: box(document.querySelector('button[aria-label="Mute"]')),
        volume: box(document.querySelector('[role="slider"][aria-label="Volume"]')),
        speed: box(document.querySelector('button[aria-label^="Playback speed"]')),
        fullscreen: box(document.querySelector('button[aria-label="Full screen"]')),
      }
    })
    const distinct = new Set(Object.values(heights))
    H.expect(
      !Object.values(heights).includes(null) && distinct.size === 1,
      `Play, Mute, the volume slider, Playback speed and Full screen should all be there at one height; they are ${JSON.stringify(heights)}`,
    )

    await H.press(dev, { name: "^Full screen$", selector: "button" })
    await H.waitFor(
      dev.page,
      () => {
        const shown = document.fullscreenElement
        return shown !== null && shown.getAttribute("role") === "group" && shown.contains(document.querySelector("video"))
          ? true
          : { seen: shown === null ? "nothing in full screen" : `${shown.tagName.toLowerCase()} ${shown.getAttribute("aria-label") || ""}` }
      },
      "Full screen to put the player, picture and bar, in the browser's full-screen mode",
    )
    await H.press(dev, { name: "^Exit full screen$", selector: "button" })
    await H.waitFor(
      dev.page,
      () => {
        const focused = document.activeElement?.getAttribute("aria-label") || document.activeElement?.tagName
        return document.fullscreenElement === null && focused === "Full screen"
          ? true
          : { seen: `full screen ${document.fullscreenElement === null ? "left" : "still on"}, focus on ${focused}` }
      },
      "Exit full screen to leave it with the focus back on Full screen",
    )

    await H.press(dev, { name: "^Play$", selector: "button" })
    await H.waitFor(
      dev.page,
      () => {
        const v = document.querySelector("video")
        return v !== null && !v.paused && v.currentTime > 0.5 ? true : { seen: v === null ? "no video" : `paused ${v.paused} at ${v.currentTime.toFixed(2)}s` }
      },
      "Play to play the video past half a second",
      { timeout: 8000 },
    )
    await H.press(dev, { name: "^Pause$", selector: "button" })
    await H.waitFor(dev.page, () => document.querySelector("video")?.paused === true, "Pause to stop the video")
    const held = await dev.page.evaluate(video)
    // A fixed wait on purpose: the check is that nothing moves during it.
    await new Promise((done) => setTimeout(done, 600))
    const later = await dev.page.evaluate(video)
    H.expect(
      later.paused && Math.abs(later.time - held.time) < 0.05,
      `a paused video should hold still; it went from ${held.time.toFixed(2)}s to ${later.time.toFixed(2)}s (paused ${later.paused})`,
    )

    const track = await dev.page.evaluate(() => {
      const r = document.querySelector('[role="slider"][aria-label="Seek"]').getBoundingClientRect()
      return { x: r.left, y: r.top + r.height / 2, width: r.width }
    })
    await dev.page.mouse.move(track.x + track.width * 0.5, track.y)
    await H.waitFor(
      dev.page,
      () => {
        // Every tooltip on the page: the one Pause opened may still be leaving.
        const tips = [...document.querySelectorAll('[data-slot="tooltip-content"]')].map((t) => (t.textContent || "").trim())
        return tips.includes("0:03") ? true : { seen: tips.length ? tips.map((t) => `"${t}"`).join(", ") : "no tooltip" }
      },
      "pointing at the middle of the scrubber to show 0:03 in a tooltip",
      { timeout: 3000 },
    )
    await dev.page.mouse.click(track.x + track.width * 0.75, track.y)
    await H.waitFor(
      dev.page,
      () => {
        const v = document.querySelector("video")
        return v !== null && Math.abs(v.currentTime - 4.5) < 0.2 ? true : { seen: v === null ? "no video" : `${v.currentTime.toFixed(2)}s` }
      },
      "a click three quarters along the scrubber to jump to about 4.5s",
    )
    const after = await dev.page.evaluate(video)
    H.expect(after.paused, `a jump on a paused video should leave it paused; it is playing at ${after.time.toFixed(2)}s`)
    await dev.page.close()
  },
}
