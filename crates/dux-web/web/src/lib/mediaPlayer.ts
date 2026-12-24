// The player's pure half: its status as the media element reports events, the
// scrubber's arithmetic, and its keys.

import type { Prose } from "./prose"

// How the player reads to the person: loading until the browser knows the file,
// buffering when data runs short while playing, ended on the last frame.
export type PlayerStatus = "loading" | "paused" | "playing" | "buffering" | "ended" | "failed"

// The media element events the status follows.
export type PlayerEvent =
  | "loadstart"
  | "emptied"
  | "loadedmetadata"
  | "suspend"
  | "loadeddata"
  | "canplay"
  | "canplaythrough"
  | "play"
  | "playing"
  | "pause"
  | "waiting"
  | "seeked"
  | "ended"
  | "error"

export function statusAfter(
  prev: PlayerStatus,
  event: PlayerEvent,
  element: { paused: boolean; ended: boolean },
): PlayerStatus {
  if (event === "error") return "failed"
  if (event === "loadstart" || event === "emptied") return "loading"
  if (prev === "failed") return "failed"
  const resting: PlayerStatus = element.ended ? "ended" : "paused"
  switch (event) {
    case "waiting":
      return "buffering"
    case "playing":
      return "playing"
    case "ended":
      return "ended"
    // At the end the browser pauses before it says it ended.
    case "pause":
      return resting
    case "loadeddata":
    case "canplay":
    case "canplaythrough":
      if (prev !== "loading" && prev !== "buffering") return prev
      return element.paused ? resting : "playing"
    case "seeked":
      if (prev === "ended" && !element.ended) return "paused"
      if (prev === "buffering") return element.paused ? resting : "playing"
      return prev
    // With only the metadata asked for, a browser may not say it can play until
    // Play is pressed, and a phone may load nothing at all before then.
    case "loadedmetadata":
    case "suspend":
      return prev === "loading" ? resting : prev
    case "play":
      return prev
  }
}

function knownTime(seconds: number): boolean {
  return Number.isFinite(seconds) && seconds >= 0
}

// `seconds` in the shape of `length`, so the current time and the length line up:
// hours appear when the length has them.
export function formatMediaTime(seconds: number, length: number): string {
  if (!knownTime(seconds)) return "--:--"
  const whole = Math.floor(seconds)
  const h = Math.floor(whole / 3600)
  const m = Math.floor((whole % 3600) / 60)
  const s = String(whole % 60).padStart(2, "0")
  if (h > 0 || (knownTime(length) && length >= 3600)) {
    return `${h}:${String(m).padStart(2, "0")}:${s}`
  }
  return `${m}:${s}`
}

export function fractionAtPointer(clientX: number, track: { left: number; width: number }): number {
  if (track.width <= 0) return 0
  return Math.min(1, Math.max(0, (clientX - track.left) / track.width))
}

// The end of the loaded stretch the playhead is in, as a fraction of the length.
export function loadedFraction(
  ranges: readonly { start: number; end: number }[],
  at: number,
  duration: number,
): number {
  if (!knownTime(duration) || duration === 0) return 0
  const holding = ranges.find((r) => r.start <= at && at <= r.end)
  return holding === undefined ? 0 : Math.min(1, holding.end / duration)
}

export function seekTarget(current: number, by: number, duration: number): number {
  if (!knownTime(duration)) return current
  return Math.min(duration, Math.max(0, current + by))
}

export function stepVolume(volume: number, by: number): number {
  return Math.round(Math.min(1, Math.max(0, volume + by)) * 100) / 100
}

export const SEEK_STEP_SECONDS = 5
export const VOLUME_STEP = 0.1

export type PlayerKeyAction =
  | { kind: "toggle" }
  | { kind: "seek"; by: number }
  | { kind: "volume"; by: number }

// The player's own keys, the ones a browser's own player answers to; they are not
// dux's configurable bindings and work only while the player has the focus.
export function playerKeyAction(key: string): PlayerKeyAction | null {
  switch (key) {
    case " ":
      return { kind: "toggle" }
    case "ArrowLeft":
      return { kind: "seek", by: -SEEK_STEP_SECONDS }
    case "ArrowRight":
      return { kind: "seek", by: SEEK_STEP_SECONDS }
    case "ArrowUp":
      return { kind: "volume", by: VOLUME_STEP }
    case "ArrowDown":
      return { kind: "volume", by: -VOLUME_STEP }
    default:
      return null
  }
}

export const PLAYBACK_SPEEDS = [0.5, 0.75, 1, 1.25, 1.5, 2] as const

// iOS and iPadOS leave a media element's volume to the device's own buttons: the
// element ignores a page's setting and keeps reading 1. So the element itself is
// asked, rather than the device guessed: an Android phone sets it, an iPad does not.
export function pageCanSetVolume(): boolean {
  if (typeof document === "undefined") return false
  const probe = document.createElement("audio")
  probe.volume = 0.5
  return probe.volume === 0.5
}

// What dux says about the file when the player asks: still there under a version
// (the server's ETag, null when it named none), gone, refused because its path
// leaves the folder or enters its git data, refused for any other reason (with
// dux's sentence when it gave one, and whether another try may help), or no
// answer at all.
export type MediaFileCheck =
  | { kind: "file"; version: string | null }
  | { kind: "gone" }
  | { kind: "refused" }
  | { kind: "unserved"; said: string | Prose | null; retry: boolean }
  | { kind: "unreachable" }
  | { kind: "signedOut" }

// Why the player stopped: the browser cannot decode the file, the file changed or
// went away on disk, its download broke off part-way (`confirmed` when dux named
// the same version it opened), dux will not serve it from this folder or would
// not serve it, or dux could not be reached or no longer lets this browser in.
export type PlayerTrouble =
  | { kind: "unplayable" }
  | { kind: "changed" }
  | { kind: "gone" }
  | { kind: "interrupted"; confirmed: boolean }
  | Exclude<MediaFileCheck, { kind: "file" }>

// `opened` is the version the player opened, `now` what dux says after the
// browser gave up, and `brokeOff` whether the browser says the download broke
// off rather than that the bytes would not decode.
export function troubleAfterError(
  opened: string | null,
  now: MediaFileCheck,
  brokeOff: boolean,
): PlayerTrouble {
  if (now.kind !== "file") return now
  const named = opened !== null && now.version !== null
  if (named && now.version !== opened) return { kind: "changed" }
  return brokeOff ? { kind: "interrupted", confirmed: named } : { kind: "unplayable" }
}

// Whether the page may show one of its own elements in full screen: an iPhone's
// browsers lack the API, and a frame its parent did not allow has it switched off.
export function pageCanFullscreen(): boolean {
  if (typeof document === "undefined") return false
  return document.fullscreenEnabled === true && typeof HTMLElement.prototype.requestFullscreen === "function"
}

// How long the pointer stays still, while a video plays in full screen, before
// the bar fades out of the way.
export const BAR_REST_MS = 3000

// Whether the bar fades out; `idle` says the pointer, the keys and a finger have
// been still for BAR_REST_MS.
export function barRests(now: {
  fullscreen: boolean
  idle: boolean
  status: PlayerStatus
  menuOpen: boolean
  keysInBar: boolean
}): boolean {
  return now.fullscreen && now.idle && now.status === "playing" && !now.menuOpen && !now.keysInBar
}
