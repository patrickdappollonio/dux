// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react"
import type * as React from "react"
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

import { MediaPlayer } from "./MediaPlayer"
import type { MediaFacts } from "@/lib/editorStatus"
import type { MediaKind } from "@/lib/mediaKinds"

const SRC = "/api/v1/sessions/s1/files/raw?path=demo%2Fclip.mp4"

// jsdom has no media pipeline: playing is stubbed, and each test stamps the
// element with what a browser would report before firing its events.
let play: ReturnType<typeof vi.fn>
let pause: ReturnType<typeof vi.fn>
let load: ReturnType<typeof vi.fn>
// What dux answers when the player asks about the file: its first byte, under
// the version the server names it with, unless a test says otherwise.
let fileAnswer: () => Promise<Response>
const fetchMock = vi.fn((_url: string, _init?: RequestInit) => fileAnswer())

function fileVersion(etag: string): Promise<Response> {
  return Promise.resolve(
    new Response("x", { status: 206, headers: { etag, "content-range": "bytes 0-0/1000" } }),
  )
}

beforeEach(() => {
  play = vi.fn(() => Promise.resolve())
  pause = vi.fn()
  load = vi.fn()
  vi.spyOn(HTMLMediaElement.prototype, "play").mockImplementation(play as never)
  vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(pause as never)
  vi.spyOn(HTMLMediaElement.prototype, "load").mockImplementation(load as never)
  HTMLElement.prototype.setPointerCapture = vi.fn()
  HTMLElement.prototype.releasePointerCapture = vi.fn()
  fileAnswer = () => fileVersion('"v1"')
  fetchMock.mockClear()
  vi.stubGlobal("fetch", fetchMock)
})

afterEach(() => {
  cleanup()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
})

function mount(kind: MediaKind = "video", path = "demo/clip.mp4", around?: (event: React.KeyboardEvent) => void) {
  const onFacts = vi.fn<(facts: MediaFacts | null) => void>()
  const player = <MediaPlayer src={SRC} path={path} kind={kind} onFacts={onFacts} />
  const view = render(around === undefined ? player : <div onKeyDown={around}>{player}</div>)
  const media = view.container.querySelector(kind) as HTMLMediaElement
  return { ...view, media, onFacts }
}

// The browser gives up on the file: `code` is the MediaError code it reports.
function fail(media: HTMLMediaElement, code: number) {
  stamp(media, { error: { code } })
  emit(media, "error")
}

const MEDIA_ERR_NETWORK = 2
const MEDIA_ERR_SRC_NOT_SUPPORTED = 4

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
    const { media, container } = mount()
    ready(media)
    stamp(media, { paused: false })
    emit(media, "playing")
    stamp(media, { paused: true, ended: true, currentTime: 100 })
    emit(media, "timeupdate", "pause", "ended")
    expect(button("Play again")).toBeTruthy()
    expect(screen.getByText("1:40 / 1:40")).toBeTruthy()
    // Nothing reloads the element or seeks it back, so its last frame stays up.
    expect(container.querySelector("video")).toBe(media)
    expect(media.getAttribute("src")).toBe(SRC)
    expect(load).not.toHaveBeenCalled()
    expect(media.currentTime).toBe(100)
    fireEvent.click(button("Play again"))
    expect(play).toHaveBeenCalledTimes(1)
  })

  it("says in words when the browser cannot play the file and offers a download and another try", async () => {
    const { media, container } = mount()
    emit(media, "loadstart")
    fail(media, MEDIA_ERR_SRC_NOT_SUPPORTED)
    expect(await screen.findByText(/can.t play/)).toBeTruthy()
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
    stamp(media, { videoWidth: undefined, videoHeight: undefined })
    expect(screen.getByText("song.mp3")).toBeTruthy()
    expect(button("Play")).toBeTruthy()
    expect(screen.getByRole("slider", { name: "Seek" })).toBeTruthy()
    expect(screen.queryByText(/no picture/)).toBeNull()
  })

  // An HEVC recording in a browser with no HEVC decoder opens like this, and so
  // does an mp4 that holds only sound: no browser API tells the two apart.
  it("says when a video plays its sound but shows no picture, keeps the sound playable, and offers a download", () => {
    const { media } = mount("video", "demo/talk.mp4")
    stamp(media, { videoWidth: 0, videoHeight: 0 })
    ready(media)
    stamp(media, { videoWidth: 0, videoHeight: 0 })
    emit(media, "loadedmetadata")
    expect(screen.getByText(/plays the sound of/).textContent).toMatch(/shows no picture/)
    expect(button("Play")).toBeTruthy()
    fireEvent.click(button("Play"))
    expect(play).toHaveBeenCalledTimes(1)
    const download = screen.getByRole("link", { name: "Download" })
    expect(download.getAttribute("href")).toBe(SRC)
    expect(download.getAttribute("download")).toBe("talk.mp4")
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

describe("when the file stops playing", () => {
  it("says the file changed on disk when dux now names another version of it, and Retry loads it again", async () => {
    const { media, container } = mount()
    ready(media)
    await vi.waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(1))
    const [, init] = fetchMock.mock.calls[0]
    expect(new Headers(init?.headers).get("range")).toBe("bytes=0-0")
    fileAnswer = () => fileVersion('"v2"')
    fail(media, MEDIA_ERR_NETWORK)
    expect(await screen.findByText(/changed on disk/)).toBeTruthy()
    expect(screen.queryByText(/can.t play/)).toBeNull()
    fireEvent.click(button("Retry"))
    const fresh = container.querySelector("video") as HTMLMediaElement
    expect(fresh).not.toBe(media)
    expect(fresh.getAttribute("src")).toBe(SRC)
  })

  it("says the file is gone when dux no longer finds it", async () => {
    const { media } = mount()
    ready(media)
    await vi.waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(1))
    fileAnswer = () =>
      Promise.resolve(new Response("{}", { status: 404, headers: { "x-dux-reason": "unknown" } }))
    fail(media, MEDIA_ERR_SRC_NOT_SUPPORTED)
    expect(await screen.findByText(/is gone/)).toBeTruthy()
    expect(button("Retry")).toBeTruthy()
  })

  it("says dux could not be reached when nothing answers, or when the download broke off from a file that did not change", async () => {
    const first = mount()
    ready(first.media)
    await vi.waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(1))
    fileAnswer = () => Promise.reject(new TypeError("Failed to fetch"))
    fail(first.media, MEDIA_ERR_NETWORK)
    expect(await screen.findByText(/could not be reached/)).toBeTruthy()
    first.unmount()

    fileAnswer = () => fileVersion('"v1"')
    const second = mount()
    ready(second.media)
    await vi.waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(3))
    fail(second.media, MEDIA_ERR_NETWORK)
    expect(await screen.findByText(/could not be reached/)).toBeTruthy()
    expect(screen.queryByText(/can.t play/)).toBeNull()
  })

  it("says the sign-in ended when dux refuses this browser", async () => {
    const { media } = mount()
    ready(media)
    await vi.waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(1))
    fileAnswer = () =>
      Promise.resolve(new Response("{}", { status: 401, headers: { "x-dux-reason": "auth-required" } }))
    fail(media, MEDIA_ERR_NETWORK)
    expect(await screen.findByText(/sign-in to dux ended/)).toBeTruthy()
    expect(button("Retry")).toBeTruthy()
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
    expect(screen.getByText("0:50").closest("[data-slot=tooltip-content]")).not.toBeNull()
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

  it("lets the keyboard reach both tracks, which say where they stand", () => {
    const { media } = mount()
    ready(media)
    stamp(media, { currentTime: 20, volume: 0.5 })
    emit(media, "timeupdate", "volumechange")
    for (const [name, text] of [
      ["Seek", "0:20 of 1:40"],
      ["Volume", "50%"],
    ]) {
      const slider = screen.getByRole("slider", { name })
      act(() => slider.focus())
      expect(document.activeElement).toBe(slider)
      expect(slider.getAttribute("aria-valuetext")).toBe(text)
    }
  })

  it("keeps the keys it acts on from the editor and the app around it, and passes on every other", () => {
    const around = vi.fn()
    const onWindow = vi.fn()
    window.addEventListener("keydown", onWindow)
    try {
      const { media } = mount("video", "demo/clip.mp4", around)
      ready(media)
      stamp(media, { currentTime: 20, volume: 0.5 })
      const player = screen.getByRole("group", { name: /clip\.mp4/ })
      for (const key of [" ", "ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"]) {
        fireEvent.keyDown(player, { key })
      }
      fireEvent.keyDown(screen.getByRole("slider", { name: "Seek" }), { key: "Home" })
      expect(around).not.toHaveBeenCalled()
      expect(onWindow).not.toHaveBeenCalled()

      fireEvent.keyDown(player, { key: "s" })
      fireEvent.keyDown(player, { key: "Escape" })
      fireEvent.keyDown(player, { key: "ArrowRight", ctrlKey: true })
      expect(around).toHaveBeenCalledTimes(3)
      expect(onWindow).toHaveBeenCalledTimes(3)
      expect(media.currentTime).toBe(0)
    } finally {
      window.removeEventListener("keydown", onWindow)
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

describe("where a page cannot set the volume", () => {
  // iOS and iPadOS leave the volume to the device's buttons: the element ignores
  // a page's setting and keeps reading 1.
  beforeEach(() => {
    vi.spyOn(HTMLMediaElement.prototype, "volume", "set").mockImplementation(() => {})
    vi.spyOn(HTMLMediaElement.prototype, "volume", "get").mockReturnValue(1)
  })

  it("offers mute alone, and leaves the up and down keys to the page", () => {
    const around = vi.fn()
    const { media } = mount("video", "demo/clip.mp4", around)
    ready(media)
    expect(button("Mute")).toBeTruthy()
    expect(screen.queryByRole("slider", { name: "Volume" })).toBeNull()
    const player = screen.getByRole("group", { name: /clip\.mp4/ })
    expect(fireEvent.keyDown(player, { key: "ArrowUp" })).toBe(true)
    expect(fireEvent.keyDown(player, { key: "ArrowDown" })).toBe(true)
    expect(around).toHaveBeenCalledTimes(2)
    expect(media.volume).toBe(1)
  })
})

describe("the layout", () => {
  it("keeps the bar below the picture, never over it", () => {
    const { media, container } = mount()
    ready(media)
    const stage = container.querySelector("[data-part=stage]") as HTMLElement
    const bar = container.querySelector("[data-part=bar]") as HTMLElement
    expect(stage.contains(bar)).toBe(false)
    expect(stage.compareDocumentPosition(bar) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
  })
})
