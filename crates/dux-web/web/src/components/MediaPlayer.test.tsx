// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react"
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

import { MediaPlayer } from "./MediaPlayer"
import type { MediaFacts } from "@/lib/editorStatus"
import type { MediaKind } from "@/lib/mediaKinds"

const SRC = "/api/v1/sessions/s1/files/raw?path=demo%2Fclip.mp4"

// jsdom has no media pipeline: playing is stubbed, and each test stamps the
// element with what a browser would report before firing its events.
let play: ReturnType<typeof vi.fn>
let pause: ReturnType<typeof vi.fn>

beforeEach(() => {
  play = vi.fn(() => Promise.resolve())
  pause = vi.fn()
  vi.spyOn(HTMLMediaElement.prototype, "play").mockImplementation(play as never)
  vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(pause as never)
  vi.spyOn(HTMLMediaElement.prototype, "load").mockImplementation(() => {})
  HTMLElement.prototype.setPointerCapture = vi.fn()
  HTMLElement.prototype.releasePointerCapture = vi.fn()
})

afterEach(() => {
  cleanup()
  vi.restoreAllMocks()
})

function mount(kind: MediaKind = "video", path = "demo/clip.mp4") {
  const onFacts = vi.fn<(facts: MediaFacts | null) => void>()
  const view = render(<MediaPlayer src={SRC} path={path} kind={kind} onFacts={onFacts} />)
  const media = view.container.querySelector(kind) as HTMLMediaElement
  return { ...view, media, onFacts }
}

function stamp(media: HTMLMediaElement, values: Record<string, unknown>) {
  for (const [key, value] of Object.entries(values)) {
    Object.defineProperty(media, key, { value, configurable: true, writable: true })
  }
}

function emit(media: HTMLMediaElement, ...events: string[]) {
  for (const name of events) act(() => void media.dispatchEvent(new Event(name)))
}

// A video the browser has opened and can play, waiting at the start.
function ready(media: HTMLMediaElement, duration = 100) {
  stamp(media, {
    paused: true,
    ended: false,
    duration,
    currentTime: 0,
    volume: 1,
    muted: false,
    playbackRate: 1,
    videoWidth: 1280,
    videoHeight: 720,
    buffered: { length: 0, start: () => 0, end: () => 0 },
  })
  emit(media, "loadstart", "loadedmetadata", "canplay")
}

const button = (name: string | RegExp) => screen.getByRole("button", { name })

describe("the control bar's states", () => {
  it("says it is loading, then waits paused with play offered; never the browser's own controls, never playing by itself", () => {
    const { media } = mount()
    stamp(media, { paused: true, ended: false })
    emit(media, "loadstart")
    expect(screen.getByText(/Loading/)).toBeTruthy()
    ready(media)
    expect(screen.queryByText(/Loading/)).toBeNull()
    expect(button("Play")).toBeTruthy()
    expect(media.hasAttribute("controls")).toBe(false)
    expect(media.autoplay).toBe(false)
    expect(media.loop).toBe(false)
    expect(play).not.toHaveBeenCalled()
  })

  it("plays on Play, offers Pause while playing, and says when it is buffering", () => {
    const { media } = mount()
    ready(media)
    fireEvent.click(button("Play"))
    expect(play).toHaveBeenCalledTimes(1)
    stamp(media, { paused: false })
    emit(media, "play", "playing")
    expect(button("Pause")).toBeTruthy()
    emit(media, "waiting")
    expect(screen.getByText(/Buffering/)).toBeTruthy()
    emit(media, "canplay")
    expect(screen.queryByText(/Buffering/)).toBeNull()
    fireEvent.click(button("Pause"))
    expect(pause).toHaveBeenCalled()
  })

  it("stays on the last frame when it ends and offers to play again", () => {
    const { media } = mount()
    ready(media)
    stamp(media, { paused: false })
    emit(media, "playing")
    stamp(media, { paused: true, ended: true, currentTime: 100 })
    emit(media, "timeupdate", "pause", "ended")
    expect(button("Play again")).toBeTruthy()
    expect(screen.getByText("1:40 / 1:40")).toBeTruthy()
    // The picture is still there: nothing resets it to the start.
    expect(media.isConnected).toBe(true)
    fireEvent.click(button("Play again"))
    expect(play).toHaveBeenCalledTimes(1)
  })

  it("says in words when the browser cannot play the file and offers a download and another try", () => {
    const { media, container } = mount()
    emit(media, "loadstart", "error")
    expect(screen.getByText(/can.t play/)).toBeTruthy()
    expect(screen.getByText("clip.mp4")).toBeTruthy()
    expect(screen.queryByRole("button", { name: "Play" })).toBeNull()
    const download = screen.getByRole("link", { name: "Download" })
    expect(download.getAttribute("href")).toBe(SRC)
    expect(download.getAttribute("download")).toBe("clip.mp4")
    fireEvent.click(button("Retry"))
    const fresh = container.querySelector("video") as HTMLMediaElement
    stamp(fresh, { paused: true, ended: false })
    emit(fresh, "loadstart")
    expect(screen.getByText(/Loading/)).toBeTruthy()
    expect(screen.queryByText(/can.t play/)).toBeNull()
  })

  it("shows a song's name with the same bar and no picture", () => {
    const { media, container } = mount("audio", "music/song.mp3")
    expect(container.querySelector("video")).toBeNull()
    ready(media, 61)
    expect(screen.getByText("song.mp3")).toBeTruthy()
    expect(button("Play")).toBeTruthy()
    expect(screen.getByRole("slider", { name: "Seek" })).toBeTruthy()
  })

  it("reports the length and the picture size, and stops when the file is left", () => {
    const { media, onFacts, unmount } = mount()
    ready(media, 95.5)
    expect(onFacts).toHaveBeenLastCalledWith({
      path: "demo/clip.mp4",
      duration: 95.5,
      width: 1280,
      height: 720,
    })
    unmount()
    expect(pause).toHaveBeenCalled()
    expect(media.hasAttribute("src")).toBe(false)
  })
})

describe("the scrubber", () => {
  function track(slider: HTMLElement) {
    slider.getBoundingClientRect = () =>
      ({ left: 0, width: 200, top: 0, height: 24, right: 200, bottom: 24, x: 0, y: 0, toJSON: () => ({}) }) as DOMRect
  }

  it("seeks where it is clicked and dragged, and shows the time under the pointer", () => {
    const { media } = mount()
    ready(media)
    const seek = screen.getByRole("slider", { name: "Seek" })
    track(seek)
    fireEvent.pointerMove(seek, { clientX: 100, pointerId: 1 })
    expect(within(seek).getByText("0:50")).toBeTruthy()
    fireEvent.pointerDown(seek, { clientX: 50, pointerId: 1, button: 0 })
    expect(media.currentTime).toBe(25)
    fireEvent.pointerMove(seek, { clientX: 150, pointerId: 1, buttons: 1 })
    expect(media.currentTime).toBe(75)
    fireEvent.pointerUp(seek, { clientX: 150, pointerId: 1 })
    fireEvent.pointerMove(seek, { clientX: 180, pointerId: 1, buttons: 0 })
    expect(media.currentTime).toBe(75)
    expect(seek.getAttribute("aria-valuetext")).toBe("1:15 of 1:40")
  })

  it("shows what has played and what has loaded", () => {
    const { media, container } = mount()
    ready(media)
    stamp(media, {
      currentTime: 10,
      buffered: { length: 1, start: () => 0, end: () => 40 },
    })
    emit(media, "timeupdate", "progress")
    expect((container.querySelector("[data-part=played]") as HTMLElement).style.width).toBe("10%")
    expect((container.querySelector("[data-part=loaded]") as HTMLElement).style.width).toBe("40%")
  })
})

describe("the player's keys", () => {
  it("plays and pauses with the space bar, steps with left and right, and changes the volume with up and down", () => {
    const { media } = mount()
    ready(media)
    stamp(media, { currentTime: 20, volume: 0.5 })
    const player = screen.getByRole("group", { name: /clip\.mp4/ })
    fireEvent.keyDown(player, { key: " " })
    expect(play).toHaveBeenCalledTimes(1)
    fireEvent.keyDown(player, { key: "ArrowRight" })
    expect(media.currentTime).toBe(25)
    fireEvent.keyDown(player, { key: "ArrowLeft" })
    fireEvent.keyDown(player, { key: "ArrowLeft" })
    expect(media.currentTime).toBe(15)
    fireEvent.keyDown(player, { key: "ArrowUp" })
    expect(media.volume).toBe(0.6)
    fireEvent.keyDown(player, { key: "ArrowDown" })
    fireEvent.keyDown(player, { key: "ArrowDown" })
    expect(media.volume).toBe(0.4)
  })

  it("leaves the space bar to a focused button and the arrows to the volume slider", () => {
    const { media } = mount()
    ready(media)
    stamp(media, { currentTime: 20, volume: 0.5 })
    fireEvent.keyDown(button("Mute"), { key: " " })
    expect(play).not.toHaveBeenCalled()
    fireEvent.keyDown(screen.getByRole("slider", { name: "Volume" }), { key: "ArrowRight" })
    expect(media.volume).toBe(0.6)
    expect(media.currentTime).toBe(20)
  })

  it("names every control and lets each take the focus", () => {
    const { media } = mount()
    ready(media)
    for (const name of ["Play", "Mute", /Playback speed/]) {
      const control = button(name)
      expect(control.tabIndex).toBe(0)
    }
    for (const name of ["Seek", "Volume"]) {
      expect(screen.getByRole("slider", { name }).tabIndex).toBe(0)
    }
  })

  it("mutes, and changes the speed from its menu", async () => {
    const { media } = mount()
    ready(media)
    fireEvent.click(button("Mute"))
    expect(media.muted).toBe(true)
    fireEvent.click(button(/Playback speed/))
    fireEvent.click(await screen.findByRole("menuitem", { name: /1\.5×/ }))
    expect(media.playbackRate).toBe(1.5)
  })
})

describe("on a phone", () => {
  it("keeps the bar below the picture, and every control a finger's size", () => {
    const { media, container } = mount()
    ready(media)
    const stage = container.querySelector("[data-part=stage]") as HTMLElement
    const bar = container.querySelector("[data-part=bar]") as HTMLElement
    expect(stage.contains(bar)).toBe(false)
    expect(stage.compareDocumentPosition(bar) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
    for (const control of within(bar).getAllByRole("button")) {
      expect(control.className, control.getAttribute("aria-label") ?? "").toMatch(/max-md:min-h-10/)
    }
    expect(screen.getByRole("slider", { name: "Seek" }).className).toMatch(/max-md:h-10/)
    // A phone sets the volume with its own buttons; mute stays.
    expect(screen.getByRole("slider", { name: "Volume" }).closest("[data-part=volume]")?.className).toMatch(
      /max-md:hidden/,
    )
  })
})
