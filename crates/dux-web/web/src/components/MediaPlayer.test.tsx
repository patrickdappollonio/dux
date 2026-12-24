// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react"
import type * as React from "react"
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

import { MediaPlayer } from "./MediaPlayer"
import { TOUCH_HEIGHT, TOUCH_WIDTH } from "@/components/ui/action-button"
import { retryAuthGate } from "@/lib/authGate"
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

// The element's own volume property, which a test may stand in for.
const realVolume = Object.getOwnPropertyDescriptor(HTMLMediaElement.prototype, "volume")

afterEach(() => {
  cleanup()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
  const volume = Object.getOwnPropertyDescriptor(HTMLMediaElement.prototype, "volume")
  expect(volume?.get).toBe(realVolume?.get)
  expect(volume?.set).toBe(realVolume?.set)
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
  // does an mp4 that holds only sound. Only one browser lists a file's tracks
  // (videoTracks), so the player tells the two apart in none.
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

  it("says dux could not be reached when nothing answers", async () => {
    const { media } = mount()
    ready(media)
    await vi.waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(1))
    fileAnswer = () => Promise.reject(new TypeError("Failed to fetch"))
    fail(media, MEDIA_ERR_NETWORK)
    expect(await screen.findByText(/could not be reached/)).toBeTruthy()
  })

  it("says the file stopped loading part-way when the download broke off and dux still has it unchanged", async () => {
    const { media } = mount()
    ready(media)
    await vi.waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(1))
    fail(media, MEDIA_ERR_NETWORK)
    expect(await screen.findByText(/stopped loading part-way, though dux still has it as it was/)).toBeTruthy()
    expect(screen.queryByText(/could not be reached/)).toBeNull()
    expect(screen.queryByText(/can.t play/)).toBeNull()
    expect(button("Retry")).toBeTruthy()
  })

  // A refusal as dux's routes write it: the reason in a header and the body,
  // with the sentence and the names in it.
  function refusal(status: number, reason: string, message?: string, segments?: unknown[]): Promise<Response> {
    const body = message === undefined ? "" : JSON.stringify({ error: reason, message, segments })
    return Promise.resolve(new Response(body, { status, headers: { "x-dux-reason": reason } }))
  }

  it("gives dux's own sentence for a path dux will not serve from this folder, with no other try, and never that its format cannot play", async () => {
    const { media } = mount("video", "demo/escape.mp4")
    emit(media, "loadstart")
    fileAnswer = () =>
      refusal(400, "invalid", "demo/escape.mp4 leaves this folder, so dux will not serve it.", [
        { name: "demo/escape.mp4", quoted: false },
        " leaves this folder, so dux will not serve it.",
      ])
    fail(media, MEDIA_ERR_SRC_NOT_SUPPORTED)
    const said = await screen.findByText(/leaves this folder/)
    expect(said.textContent).toBe("demo/escape.mp4 leaves this folder, so dux will not serve it.")
    expect(screen.queryByText(/can.t play/)).toBeNull()
    expect(screen.queryByRole("link", { name: "Download" })).toBeNull()
    expect(screen.queryByRole("button", { name: "Retry" })).toBeNull()
  })

  it("gives dux's own sentence for a name the disk refused, never that the path leads outside the folder", async () => {
    const { media } = mount("video", "demo/long.mp4")
    emit(media, "loadstart")
    fileAnswer = () =>
      refusal(400, "invalid", "dux could not read the file demo/long.mp4: File name too long. Fix the name or the value and send it again.", [
        "dux could not read the file ",
        { name: "demo/long.mp4", quoted: false },
        ": File name too long. Fix the name or the value and send it again.",
      ])
    fail(media, MEDIA_ERR_SRC_NOT_SUPPORTED)
    const said = await screen.findByText(/File name too long/)
    expect(said.textContent).toBe(
      "dux could not read the file demo/long.mp4: File name too long. Fix the name or the value and send it again.",
    )
    expect(screen.queryByText(/outside/)).toBeNull()
  })

  it("gives dux's own sentence for a file it refuses because of what is on disk, and offers another try, since that can change", async () => {
    const { media } = mount("video", "demo/link.mp4")
    emit(media, "loadstart")
    fileAnswer = () =>
      refusal(422, "refused", "demo/link.mp4 is a symbolic link, so dux did not read the file. Open or edit its target directly instead.", [
        { name: "demo/link.mp4", quoted: false },
        " is a symbolic link, so dux did not read the file. Open or edit its target directly instead.",
      ])
    fail(media, MEDIA_ERR_SRC_NOT_SUPPORTED)
    const said = await screen.findByText(/symbolic link/)
    expect(said.textContent).toBe(
      "demo/link.mp4 is a symbolic link, so dux did not read the file. Open or edit its target directly instead.",
    )
    expect(screen.queryByText(/can.t play/)).toBeNull()
    expect(screen.queryByRole("link", { name: "Download" })).toBeNull()
    expect(button("Retry")).toBeTruthy()
  })

  it("gives dux's sentence alone when it failed inside, and offers another try", async () => {
    const { media } = mount()
    ready(media)
    await vi.waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(1))
    fileAnswer = () => refusal(500, "failed", "dux could not read the file: the task stopped. Try again.")
    fail(media, MEDIA_ERR_NETWORK)
    const said = await screen.findByText(/could not read the file/)
    expect(said.textContent).toBe("dux could not read the file: the task stopped. Try again.")
    expect(screen.queryByText(/could not be reached/)).toBeNull()
    expect(button("Retry")).toBeTruthy()
  })

  it("says only that dux could not serve the file when dux's refusal holds no sentence", async () => {
    const { media } = mount()
    ready(media)
    await vi.waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(1))
    fileAnswer = () => refusal(413, "too-large")
    fail(media, MEDIA_ERR_SRC_NOT_SUPPORTED)
    const said = await screen.findByText(/could not serve/)
    expect(said.textContent).toBe("dux could not serve clip.mp4.")
    expect(screen.queryByText(/can.t play/)).toBeNull()
  })

  it("says an empty file is empty, and offers another try", async () => {
    const { media } = mount("video", "demo/empty.mp4")
    emit(media, "loadstart")
    fileAnswer = () =>
      Promise.resolve(new Response(null, { status: 416, headers: { "content-range": "bytes */0" } }))
    fail(media, MEDIA_ERR_SRC_NOT_SUPPORTED)
    const said = await screen.findByText(/is empty/)
    expect(said.textContent).toMatch(/^empty\.mp4 is empty/)
    expect(screen.queryByText(/could not serve/)).toBeNull()
    expect(screen.queryByText(/can.t play/)).toBeNull()
    expect(screen.queryByRole("link", { name: "Download" })).toBeNull()
    expect(button("Retry")).toBeTruthy()
  })

  it("says a refusal that came with no reason and no sentence gave none, never that dux could not serve the file, and offers another try", async () => {
    const { media } = mount()
    ready(media)
    await vi.waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(1))
    fileAnswer = () => Promise.resolve(new Response("<html>Forbidden</html>", { status: 403 }))
    fail(media, MEDIA_ERR_SRC_NOT_SUPPORTED)
    const said = await screen.findByText(/no reason/)
    expect(said.textContent).toMatch(/^clip\.mp4 stopped loading/)
    expect(screen.queryByText(/could not serve/)).toBeNull()
    expect(screen.queryByText(/can.t play/)).toBeNull()
    expect(button("Retry")).toBeTruthy()
  })

  it("never says dux still has the file as it was when dux did not name the version it opened", async () => {
    fileAnswer = () => Promise.reject(new TypeError("Failed to fetch"))
    const first = mount()
    ready(first.media)
    await vi.waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(1))
    fileAnswer = () => fileVersion('"v1"')
    fail(first.media, MEDIA_ERR_NETWORK)
    const said = await screen.findByText(/stopped loading part-way/)
    expect(said.textContent).toBe("clip.mp4 stopped loading part-way. Retry to load it again.")
    expect(button("Retry")).toBeTruthy()
    first.unmount()

    fileAnswer = () =>
      Promise.resolve(new Response("x", { status: 206, headers: { "content-range": "bytes 0-0/1000" } }))
    const second = mount()
    ready(second.media)
    await vi.waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(3))
    fail(second.media, MEDIA_ERR_NETWORK)
    expect((await screen.findByText(/stopped loading part-way/)).textContent).not.toMatch(/still has it/)
  })

  it("says the sign-in ended when dux refuses this browser", async () => {
    try {
      const { media } = mount()
      ready(media)
      await vi.waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(1))
      fileAnswer = () =>
        Promise.resolve(new Response("{}", { status: 401, headers: { "x-dux-reason": "auth-required" } }))
      fail(media, MEDIA_ERR_NETWORK)
      expect(await screen.findByText(/sign-in to dux ended/)).toBeTruthy()
      expect(button("Retry")).toBeTruthy()
    } finally {
      // The refusal signed this page out, which holds back every request after
      // it: sign it back in, so the tests after this one reach dux.
      fileAnswer = () =>
        Promise.resolve(
          new Response(JSON.stringify({ required_here: true, signed_in: true, password_set: true }), {
            status: 200,
            headers: { "content-type": "application/json" },
          }),
        )
      await retryAuthGate()
    }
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
  // The property is replaced whole rather than spied on: undoing a getter spy
  // writes back the property as it stood when that spy was made, setter spy
  // included, and vi.restoreAllMocks undoes the spies again in the order they
  // were made, so the setter spy stays on the element.
  beforeEach(() => {
    Object.defineProperty(HTMLMediaElement.prototype, "volume", {
      configurable: true,
      get: () => 1,
      set: () => {},
    })
  })

  afterEach(() => {
    if (realVolume !== undefined) Object.defineProperty(HTMLMediaElement.prototype, "volume", realVolume)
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

  // jsdom has no layout and no media queries: this holds the classes that make
  // every control 40px on a phone and under a finger, not the pixels they draw.
  it("asks for a finger's height for every control of the bar, and their row, on a phone and under a finger", () => {
    stubFullscreen()
    try {
      const { media, container } = mount()
      ready(media)
      const bar = container.querySelector("[data-part=bar]") as HTMLElement
      const has = (el: Element, classes: string) => {
        const own = el.className.split(/\s+/)
        for (const c of classes.split(" ")) expect(own, el.getAttribute("aria-label") ?? el.textContent ?? "").toContain(c)
      }
      const buttons = within(bar).getAllByRole("button")
      expect(buttons.map((b) => b.getAttribute("aria-label") ?? b.textContent)).toEqual([
        "Play",
        "Mute",
        "Playback speed: 1×",
        "Full screen",
      ])
      for (const control of buttons) has(control, TOUCH_HEIGHT)
      // An icon-only button is narrower than it is tall with a mouse.
      for (const name of ["Play", "Mute", "Full screen"]) has(button(name), TOUCH_WIDTH)
      const sliders = within(bar).getAllByRole("slider")
      expect(sliders.map((s) => s.getAttribute("aria-label"))).toEqual(["Seek", "Volume"])
      for (const slider of sliders) has(slider, "max-md:h-10 pointer-coarse:h-10")
      has(button("Play").closest("[data-part=bar] > div") as Element, "max-md:h-10 pointer-coarse:h-10")
    } finally {
      unstubFullscreen()
    }
  })
})

// jsdom has no Fullscreen API: this stands in for a browser that has one, with
// the document's one full-screen element and the event it fires on each change.
function stubFullscreen({ enabled = true }: { enabled?: boolean } = {}) {
  let shown: Element | null = null
  const change = (next: Element | null) => {
    shown = next
    act(() => void document.dispatchEvent(new Event("fullscreenchange")))
  }
  Object.defineProperty(document, "fullscreenEnabled", { value: enabled, configurable: true })
  Object.defineProperty(document, "fullscreenElement", { get: () => shown, configurable: true })
  const request = vi.fn(function (this: Element) {
    change(this)
    return Promise.resolve()
  })
  const exit = vi.fn(() => {
    if (shown === null) return Promise.reject(new TypeError("Not in fullscreen mode"))
    change(null)
    return Promise.resolve()
  })
  Object.defineProperty(HTMLElement.prototype, "requestFullscreen", { value: request, configurable: true, writable: true })
  Object.defineProperty(document, "exitFullscreen", { value: exit, configurable: true, writable: true })
  // The browser's own ways out: its Escape, a swipe, switching tabs.
  const leaveByBrowser = () => change(null)
  return { request, exit, leaveByBrowser, shown: () => shown }
}

function unstubFullscreen() {
  for (const key of ["fullscreenEnabled", "fullscreenElement", "exitFullscreen"]) {
    Reflect.deleteProperty(document, key)
  }
  Reflect.deleteProperty(HTMLElement.prototype, "requestFullscreen")
}

describe("full screen", () => {
  afterEach(() => {
    unstubFullscreen()
    vi.useRealTimers()
  })

  const playerGroup = () => screen.getByRole("group", { name: /Player for/ })

  function enter() {
    act(() => button("Full screen").focus())
    fireEvent.click(button("Full screen"))
  }

  it("offers it for a video, after the speed, and not for a song or a video that shows no picture", () => {
    stubFullscreen()
    const video = mount()
    ready(video.media)
    const speed = button(/Playback speed/)
    const full = button("Full screen")
    expect(speed.compareDocumentPosition(full) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
    video.unmount()

    const song = mount("audio", "music/song.mp3")
    ready(song.media, 61)
    expect(screen.queryByRole("button", { name: "Full screen" })).toBeNull()
    song.unmount()

    const talk = mount("video", "demo/talk.mp4")
    ready(talk.media)
    stamp(talk.media, { videoWidth: 0, videoHeight: 0 })
    emit(talk.media, "loadedmetadata")
    expect(screen.queryByRole("button", { name: "Full screen" })).toBeNull()
  })

  it("is not offered where the browser cannot put an element in full screen, or the page may not", () => {
    const bare = mount()
    ready(bare.media)
    expect(screen.queryByRole("button", { name: "Full screen" })).toBeNull()
    bare.unmount()

    stubFullscreen({ enabled: false })
    const refused = mount()
    ready(refused.media)
    expect(screen.queryByRole("button", { name: "Full screen" })).toBeNull()
  })

  it("puts the player itself in full screen, hands it the keys, and the same control leaves with the focus back on it", () => {
    const fs = stubFullscreen()
    const { media } = mount()
    ready(media)
    enter()
    expect(fs.request).toHaveBeenCalledTimes(1)
    expect(fs.shown()).toBe(playerGroup())
    expect(playerGroup().contains(media)).toBe(true)
    expect(media.hasAttribute("controls")).toBe(false)
    expect(document.activeElement).toBe(playerGroup())
    fireEvent.keyDown(playerGroup(), { key: " " })
    expect(play).toHaveBeenCalledTimes(1)
    fireEvent.click(button("Exit full screen"))
    expect(fs.exit).toHaveBeenCalledTimes(1)
    expect(fs.shown()).toBeNull()
    expect(document.activeElement).toBe(button("Full screen"))
  })

  it("leaves on Escape, which goes no further, and on the browser's own way out, with the focus back on the control", () => {
    const fs = stubFullscreen()
    const around = vi.fn()
    const { media } = mount("video", "demo/clip.mp4", around)
    ready(media)
    enter()
    fireEvent.keyDown(playerGroup(), { key: "Escape" })
    expect(fs.exit).toHaveBeenCalledTimes(1)
    expect(fs.shown()).toBeNull()
    expect(around).not.toHaveBeenCalled()
    expect(document.activeElement).toBe(button("Full screen"))

    enter()
    fs.leaveByBrowser()
    expect(button("Full screen")).toBeTruthy()
    expect(document.activeElement).toBe(button("Full screen"))
  })

  it("keeps every key from the app behind it while in full screen, and passes them on again after", () => {
    stubFullscreen()
    const around = vi.fn()
    const { media } = mount("video", "demo/clip.mp4", around)
    ready(media)
    enter()
    for (const key of ["s", "Tab", "Enter"]) fireEvent.keyDown(playerGroup(), { key })
    fireEvent.keyDown(playerGroup(), { key: "b", ctrlKey: true })
    expect(around).not.toHaveBeenCalled()
    fireEvent.click(button("Exit full screen"))
    fireEvent.keyDown(playerGroup(), { key: "s" })
    expect(around).toHaveBeenCalledTimes(1)
  })

  it("keeps the focus inside the player while in full screen", () => {
    stubFullscreen()
    render(
      <>
        <button type="button">Behind</button>
        <MediaPlayer src={SRC} path="demo/clip.mp4" kind="video" onFacts={vi.fn()} />
      </>,
    )
    const media = document.querySelector("video") as HTMLMediaElement
    ready(media)
    enter()
    act(() => screen.getByRole("button", { name: "Behind" }).focus())
    expect(playerGroup().contains(document.activeElement)).toBe(true)
  })

  it("opens the speed menu inside the player while in full screen, where it can be seen", async () => {
    stubFullscreen()
    const { media } = mount()
    ready(media)
    enter()
    fireEvent.click(button(/Playback speed/))
    const item = await screen.findByRole("menuitem", { name: /1\.5×/ })
    expect(playerGroup().contains(item)).toBe(true)
  })

  it("hands the focus back to the player after a speed is picked with the pointer", async () => {
    stubFullscreen()
    const { media } = mount()
    ready(media)
    enter()
    fireEvent.click(button(/Playback speed/))
    const item = await screen.findByRole("menuitem", { name: /1\.5×/ })
    fireEvent.pointerDown(item, { pointerType: "mouse" })
    fireEvent.click(item)
    await vi.waitFor(() => expect(screen.queryByRole("menu")).toBeNull())
    expect(media.playbackRate).toBe(1.5)
    await vi.waitFor(() => expect(document.activeElement).toBe(playerGroup()))
  })

  it("keeps a key pressed in the open speed menu from the app behind it, and the menu still answers it", async () => {
    stubFullscreen()
    const onWindow = vi.fn()
    window.addEventListener("keydown", onWindow)
    try {
      const { media } = mount()
      ready(media)
      enter()
      fireEvent.click(button(/Playback speed/))
      const item = await screen.findByRole("menuitem", { name: /1\.5×/ })
      fireEvent.keyDown(item, { key: "b", ctrlKey: true })
      fireEvent.keyDown(item, { key: "s" })
      expect(onWindow).not.toHaveBeenCalled()
      fireEvent.keyDown(item, { key: "Escape" })
      await vi.waitFor(() => expect(screen.queryByRole("menu")).toBeNull())
      expect(onWindow).not.toHaveBeenCalled()
    } finally {
      window.removeEventListener("keydown", onWindow)
    }
  })

  it("leaves full screen when the file closes, the player stops on an error, and never when nothing is in it", () => {
    const fs = stubFullscreen()
    const first = mount()
    ready(first.media)
    enter()
    first.unmount()
    expect(fs.exit).toHaveBeenCalledTimes(1)
    expect(fs.shown()).toBeNull()

    const second = mount()
    ready(second.media)
    enter()
    fail(second.media, MEDIA_ERR_SRC_NOT_SUPPORTED)
    expect(screen.queryByRole("group", { name: /Player for/ })).toBeNull()
    expect(fs.exit).toHaveBeenCalledTimes(2)
    expect(fs.shown()).toBeNull()
    second.unmount()

    const third = mount()
    ready(third.media)
    third.unmount()
    expect(fs.exit).toHaveBeenCalledTimes(2)
  })

  describe("the bar", () => {
    const bar = () => document.querySelector("[data-part=bar]") as HTMLElement
    const resting = () => bar().hasAttribute("data-resting")
    const wait = (ms: number) => act(() => void vi.advanceTimersByTime(ms))

    function playing(media: HTMLMediaElement) {
      stamp(media, { paused: false })
      emit(media, "play", "playing")
    }

    beforeEach(() => {
      vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] })
    })

    it("rests while a video plays in full screen and the pointer is still, and comes back on movement, a touch or a key", () => {
      stubFullscreen()
      const { media } = mount()
      ready(media)
      enter()
      playing(media)
      wait(2900)
      expect(resting()).toBe(false)
      wait(200)
      expect(resting()).toBe(true)
      fireEvent.pointerMove(playerGroup(), { pointerType: "mouse" })
      expect(resting()).toBe(false)
      wait(3100)
      expect(resting()).toBe(true)
      fireEvent.keyDown(playerGroup(), { key: "Shift" })
      expect(resting()).toBe(false)
      wait(3100)
      // A touch on the picture while the bar rests brings it back and leaves
      // the video playing.
      const stage = document.querySelector("[data-part=stage]") as HTMLElement
      fireEvent.pointerDown(media, { pointerType: "touch" })
      fireEvent.click(media)
      expect(resting()).toBe(false)
      expect(pause).not.toHaveBeenCalled()
      expect(stage.contains(media)).toBe(true)
    })

    it("never rests outside full screen, while paused, while the speed menu is open, or while the keyboard is on one of its controls", async () => {
      stubFullscreen()
      const { media } = mount()
      ready(media)
      playing(media)
      wait(5000)
      expect(resting()).toBe(false)

      stamp(media, { paused: true })
      emit(media, "pause")
      enter()
      wait(5000)
      expect(resting()).toBe(false)

      playing(media)
      fireEvent.click(button(/Playback speed/))
      await act(async () => {})
      expect(screen.getByRole("menuitem", { name: /1\.5×/ })).toBeTruthy()
      wait(5000)
      expect(resting()).toBe(false)
      fireEvent.keyDown(screen.getByRole("menu"), { key: "Escape" })
      wait(5000)

      fireEvent.keyDown(playerGroup(), { key: "Tab" })
      act(() => button("Mute").focus())
      wait(5000)
      expect(resting()).toBe(false)
    })

    // A browser focuses what a press lands on; the player takes the focus back,
    // so nothing out of sight keeps it and the space bar still plays and pauses.
    function press(control: HTMLElement) {
      fireEvent.pointerDown(control, { pointerType: "mouse" })
      act(() => control.focus())
      fireEvent.click(control)
    }

    it("hands the focus back to the player after a control is pressed with the pointer, so it rests and the space bar plays and pauses", () => {
      stubFullscreen()
      const { media } = mount()
      ready(media)
      enter()
      playing(media)
      press(button("Mute"))
      expect(media.muted).toBe(true)
      expect(document.activeElement).toBe(playerGroup())
      wait(3100)
      expect(resting()).toBe(true)
      fireEvent.keyDown(document.activeElement as HTMLElement, { key: " " })
      expect(pause).toHaveBeenCalledTimes(1)
      expect(media.muted).toBe(true)

      const seek = screen.getByRole("slider", { name: "Seek" })
      seek.getBoundingClientRect = () =>
        ({ left: 0, width: 100, top: 0, height: 24, right: 100, bottom: 24, x: 0, y: 0, toJSON: () => ({}) }) as DOMRect
      fireEvent.pointerDown(seek, { pointerType: "mouse", button: 0, clientX: 50, pointerId: 1 })
      act(() => seek.focus())
      fireEvent.pointerUp(seek, { pointerType: "mouse", clientX: 50, pointerId: 1 })
      fireEvent.click(seek)
      expect(media.currentTime).toBe(50)
      expect(document.activeElement).toBe(playerGroup())
    })

    it("keeps the focus where the keyboard pressed a control", () => {
      stubFullscreen()
      const { media } = mount()
      ready(media)
      enter()
      playing(media)
      fireEvent.keyDown(playerGroup(), { key: "Tab" })
      act(() => button("Mute").focus())
      fireEvent.keyDown(button("Mute"), { key: "Enter" })
      fireEvent.click(button("Mute"))
      expect(media.muted).toBe(true)
      expect(document.activeElement).toBe(button("Unmute"))
      wait(5000)
      expect(resting()).toBe(false)
    })

    // The menu opens on the frame after the mouse button goes down.
    async function openSpeedWithPointer() {
      const trigger = button(/Playback speed/)
      fireEvent.pointerDown(trigger, { pointerType: "mouse" })
      fireEvent.mouseDown(trigger)
      act(() => trigger.focus())
      fireEvent.pointerUp(trigger, { pointerType: "mouse" })
      fireEvent.mouseUp(trigger)
      fireEvent.click(trigger)
      await vi.waitFor(() => expect(screen.getByRole("menu")).toBeTruthy())
    }

    it("hands the focus back to the player when a speed is picked with the keys from a menu the pointer opened, and stays up while the keys work in it", async () => {
      stubFullscreen()
      const { media } = mount()
      ready(media)
      enter()
      playing(media)
      await openSpeedWithPointer()
      wait(2900)
      fireEvent.keyDown(screen.getByRole("menu"), { key: "ArrowDown" })
      wait(2900)
      const item = screen.getByRole("menuitem", { name: /1\.5×/ })
      act(() => item.focus())
      fireEvent.keyDown(item, { key: "Enter" })
      await act(async () => {})
      expect(screen.queryByRole("menu")).toBeNull()
      expect(media.playbackRate).toBe(1.5)
      expect(resting()).toBe(false)
      expect(document.activeElement).toBe(playerGroup())
      wait(3100)
      expect(resting()).toBe(true)
      fireEvent.keyDown(document.activeElement as HTMLElement, { key: " " })
      expect(pause).toHaveBeenCalledTimes(1)
    })

    it("stays up with the focus on the speed control when the keys close a menu the pointer opened", async () => {
      stubFullscreen()
      const { media } = mount()
      ready(media)
      enter()
      playing(media)
      await openSpeedWithPointer()
      wait(2900)
      fireEvent.keyDown(screen.getByRole("menu"), { key: "Escape" })
      await act(async () => {})
      expect(screen.queryByRole("menu")).toBeNull()
      expect(document.activeElement).toBe(button(/Playback speed/))
      wait(5000)
      expect(resting()).toBe(false)
    })

    // A screen reader or voice control presses a control with a click alone.
    it("leaves the focus on a control a click pressed with no pointer press, even after the pointer pressed elsewhere", () => {
      stubFullscreen()
      const { media } = mount()
      ready(media)
      enter()
      playing(media)
      act(() => button("Mute").focus())
      fireEvent.click(button("Mute"))
      expect(media.muted).toBe(true)
      expect(document.activeElement).toBe(button("Unmute"))

      fireEvent.pointerDown(document.querySelector("[data-part=stage]") as HTMLElement, { pointerType: "mouse" })
      act(() => button("Unmute").focus())
      fireEvent.click(button("Unmute"))
      expect(media.muted).toBe(false)
      expect(document.activeElement).toBe(button("Mute"))
    })

    it("leaves the focus on a control a click pressed with no pointer press, after a pointer press on it that was let go elsewhere", () => {
      stubFullscreen()
      const { media } = mount()
      ready(media)
      enter()
      playing(media)
      fireEvent.pointerDown(button("Mute"), { pointerType: "mouse" })
      fireEvent.pointerUp(document.body, { pointerType: "mouse" })
      wait(1000)
      act(() => button("Mute").focus())
      fireEvent.click(button("Mute"))
      expect(media.muted).toBe(true)
      expect(document.activeElement).toBe(button("Unmute"))

      const volume = screen.getByRole("slider", { name: "Volume" })
      fireEvent.pointerDown(volume, { pointerType: "mouse", button: 0, clientX: 80, pointerId: 1 })
      fireEvent.pointerUp(volume, { pointerType: "mouse", clientX: 30, clientY: -400, pointerId: 1 })
      fireEvent.click(document.querySelector("[data-part=stage]") as HTMLElement)
      wait(1000)
      act(() => volume.focus())
      fireEvent.click(volume)
      expect(document.activeElement).toBe(volume)
    })

    it("hands the focus back to the player after a drag on a track that ends outside the bar, so it rests", () => {
      stubFullscreen()
      const { media } = mount()
      ready(media)
      enter()
      playing(media)
      const volume = screen.getByRole("slider", { name: "Volume" })
      volume.getBoundingClientRect = () =>
        ({ left: 0, width: 100, top: 0, height: 24, right: 100, bottom: 24, x: 0, y: 0, toJSON: () => ({}) }) as DOMRect
      fireEvent.pointerDown(volume, { pointerType: "mouse", button: 0, clientX: 80, pointerId: 1 })
      act(() => volume.focus())
      fireEvent.pointerMove(volume, { pointerType: "mouse", clientX: 30, clientY: -400, pointerId: 1 })
      fireEvent.pointerUp(volume, { pointerType: "mouse", clientX: 30, clientY: -400, pointerId: 1 })
      fireEvent.click(document.querySelector("[data-part=stage]") as HTMLElement)
      expect(media.volume).toBe(0.3)
      expect(document.activeElement).toBe(playerGroup())
      wait(3100)
      expect(resting()).toBe(true)
    })

    it("is back, with nothing resting, once full screen is left", () => {
      const fs = stubFullscreen()
      const { media } = mount()
      ready(media)
      enter()
      playing(media)
      wait(3100)
      expect(resting()).toBe(true)
      fs.leaveByBrowser()
      expect(resting()).toBe(false)
      wait(5000)
      expect(resting()).toBe(false)
    })
  })
})
