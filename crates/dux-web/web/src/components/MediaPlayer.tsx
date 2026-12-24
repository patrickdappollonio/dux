import { useEffect, useMemo, useRef, useState } from "react"
import type * as React from "react"
import {
  Check,
  Download,
  FileAudio,
  Gauge,
  Pause,
  Play,
  RotateCcw,
  Volume1,
  Volume2,
  VolumeX,
} from "lucide-react"

import { LoadingSentence } from "@/components/Spinner"
import { SimpleTooltip } from "@/components/SimpleTooltip"
import { ActionButton } from "@/components/ui/action-button"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { RetryButton } from "@/components/ui/retry-button"
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from "@/components/ui/tooltip"
import { isAuthInterruption } from "@/lib/apiFetch"
import type { MediaFacts } from "@/lib/editorStatus"
import type { MediaKind } from "@/lib/mediaKinds"
import {
  PLAYBACK_SPEEDS,
  VOLUME_STEP,
  formatMediaTime,
  fractionAtPointer,
  loadedFraction,
  pageCanSetVolume,
  playerKeyAction,
  seekTarget,
  statusAfter,
  stepVolume,
  troubleAfterError,
  type MediaFileCheck,
  type PlayerEvent,
  type PlayerStatus,
  type PlayerTrouble,
} from "@/lib/mediaPlayer"
import { chip, prose, renderProse, type Prose } from "@/lib/prose"
import { send, type Outcome } from "@/lib/reply"
import { cn } from "@/lib/utils"

interface MediaPlayerProps {
  src: string
  path: string
  kind: MediaKind
  // What the browser reports about the file, for the status bar; null while unknown.
  onFacts: (facts: MediaFacts | null) => void
}

// dux's own player for a video or audio file in the editor. Another try remounts
// it whole, so nothing from the failed load carries over.
export function MediaPlayer(props: MediaPlayerProps) {
  const [attempt, setAttempt] = useState(0)
  const { onFacts } = props
  return (
    <PlayerAttempt
      key={attempt}
      {...props}
      onRetry={() => {
        onFacts(null)
        setAttempt((n) => n + 1)
      }}
    />
  )
}

function baseName(path: string): string {
  return path.split("/").pop() ?? path
}

// MediaError's code for a download that broke off.
const MEDIA_ERR_NETWORK = 2

// How long the player waits for dux to say what became of the file.
const CHECK_TIMEOUT_MS = 10_000

// Asks dux for the file's first byte: whether it is still there, and which
// version it is now.
async function checkMediaFile(src: string): Promise<MediaFileCheck> {
  let outcome: Outcome
  try {
    outcome = await send("GET", src, {
      change: false,
      headers: { Range: "bytes=0-0" },
      timeoutMs: CHECK_TIMEOUT_MS,
    })
  } catch (e) {
    if (isAuthInterruption(e)) return { kind: "signedOut" }
    throw e
  }
  if (outcome.kind === "no-answer") return { kind: "unreachable" }
  if (outcome.kind === "auth") return { kind: "signedOut" }
  if (outcome.reason === "unknown") return { kind: "gone" }
  return { kind: "file", version: outcome.taken ? (outcome.reply.headers?.get("etag") ?? null) : null }
}

function PlayerAttempt({
  src,
  path,
  kind,
  onFacts,
  onRetry,
}: MediaPlayerProps & { onRetry: () => void }) {
  const mediaRef = useRef<HTMLVideoElement & HTMLAudioElement>(null)
  const rootRef = useRef<HTMLDivElement>(null)
  const [status, setStatus] = useState<PlayerStatus>("loading")
  const [time, setTime] = useState(0)
  const [duration, setDuration] = useState(Number.NaN)
  const [loaded, setLoaded] = useState(0)
  const [volume, setVolume] = useState(1)
  const [muted, setMuted] = useState(false)
  const [rate, setRate] = useState(1)
  // A video file whose metadata shows no picture: one that holds only sound, or
  // one whose picture this browser cannot decode.
  const [noPicture, setNoPicture] = useState(false)
  const [canSetVolume] = useState(pageCanSetVolume)
  // Why it stopped, once dux has been asked; null until then.
  const [trouble, setTrouble] = useState<PlayerTrouble | null>(null)
  // The version of the file this player opened, to tell a changed file apart.
  const openedVersion = useRef<string | null>(null)
  const live = useRef(true)
  const name = baseName(path)
  const picture = kind === "video" && !noPicture

  useEffect(() => {
    live.current = true
    void checkMediaFile(src).then((check) => {
      if (live.current && check.kind === "file") openedVersion.current = check.version
    })
    return () => {
      live.current = false
    }
  }, [src])

  // Leaving the file stops it, and dropping the source ends the download too.
  useEffect(() => {
    const media = mediaRef.current
    return () => {
      if (media === null) return
      media.pause()
      media.removeAttribute("src")
      media.load()
    }
  }, [])

  function findTrouble() {
    const brokeOff = mediaRef.current?.error?.code === MEDIA_ERR_NETWORK
    void checkMediaFile(src).then((now) => {
      if (live.current) setTrouble(troubleAfterError(openedVersion.current, now, brokeOff))
    })
  }

  function follow(event: PlayerEvent) {
    const media = mediaRef.current
    if (media === null) return
    const now = { paused: media.paused, ended: media.ended }
    setStatus((prev) => statusAfter(prev, event, now))
  }

  function readFacts() {
    const media = mediaRef.current
    if (media === null) return
    setDuration(media.duration)
    const video = kind === "video"
    if (video) setNoPicture(media.videoWidth === 0)
    onFacts({
      path,
      duration: Number.isFinite(media.duration) ? media.duration : null,
      width: video ? media.videoWidth : null,
      height: video ? media.videoHeight : null,
    })
  }

  function readLoaded() {
    const media = mediaRef.current
    if (media === null) return
    const ranges = Array.from({ length: media.buffered.length }, (_, i) => ({
      start: media.buffered.start(i),
      end: media.buffered.end(i),
    }))
    setLoaded(loadedFraction(ranges, media.currentTime, media.duration))
  }

  function togglePlay() {
    const media = mediaRef.current
    if (media === null) return
    // A refused play() (a file the browser cannot decode) also fires `error`,
    // which is what the player shows.
    if (media.paused || media.ended) void media.play().catch(() => {})
    else media.pause()
  }

  function seekTo(seconds: number) {
    const media = mediaRef.current
    if (media === null) return
    media.currentTime = seconds
    setTime(seconds)
    readLoaded()
  }

  function seekBy(by: number) {
    const media = mediaRef.current
    if (media === null) return
    seekTo(seekTarget(media.currentTime, by, media.duration))
  }

  function changeVolume(next: number) {
    const media = mediaRef.current
    if (media === null) return
    media.volume = next
    if (next > 0 && media.muted) media.muted = false
    setVolume(media.volume)
    setMuted(media.muted)
  }

  function stepVolumeBy(by: number) {
    const media = mediaRef.current
    if (media === null) return
    changeVolume(stepVolume(media.volume, by))
  }

  function toggleMute() {
    const media = mediaRef.current
    if (media === null) return
    media.muted = !media.muted
    setMuted(media.muted)
  }

  function changeRate(next: number) {
    const media = mediaRef.current
    if (media === null) return
    media.playbackRate = next
    setRate(next)
  }

  function onKeyDown(event: React.KeyboardEvent<HTMLDivElement>) {
    const root = rootRef.current
    const target = event.target
    // A menu opened from the bar is portalled elsewhere; its keys are its own.
    if (root === null || !(target instanceof Element) || !root.contains(target)) return
    if (event.altKey || event.ctrlKey || event.metaKey) return
    const action = playerKeyAction(event.key)
    if (action === null) return
    if (action.kind === "volume" && !canSetVolume) return
    // A focused button presses itself on the space bar.
    if (action.kind === "toggle" && target.closest("button, a, [role=menuitem]") !== null) return
    // A key the player acts on is the player's alone: the editor and the app
    // around it never act on it too.
    event.preventDefault()
    event.stopPropagation()
    if (action.kind === "toggle") togglePlay()
    else if (action.kind === "seek") seekBy(action.by)
    else stepVolumeBy(action.by)
  }

  const mediaEvents = {
    onLoadStart: () => follow("loadstart"),
    onEmptied: () => follow("emptied"),
    onLoadedMetadata: () => {
      readFacts()
      follow("loadedmetadata")
    },
    onSuspend: () => follow("suspend"),
    onDurationChange: readFacts,
    onLoadedData: () => follow("loadeddata"),
    onCanPlay: () => follow("canplay"),
    onCanPlayThrough: () => follow("canplaythrough"),
    onPlay: () => follow("play"),
    onPlaying: () => follow("playing"),
    onPause: () => follow("pause"),
    onWaiting: () => follow("waiting"),
    onSeeked: () => {
      const media = mediaRef.current
      if (media !== null) setTime(media.currentTime)
      follow("seeked")
    },
    onEnded: () => follow("ended"),
    onError: () => {
      follow("error")
      findTrouble()
    },
    onTimeUpdate: () => {
      const media = mediaRef.current
      if (media !== null) setTime(media.currentTime)
      readLoaded()
    },
    onProgress: readLoaded,
    onVolumeChange: () => {
      const media = mediaRef.current
      if (media === null) return
      setVolume(media.volume)
      setMuted(media.muted)
    },
    onRateChange: () => {
      const media = mediaRef.current
      if (media !== null) setRate(media.playbackRate)
    },
  }

  if (status === "failed") {
    return <Stopped trouble={trouble} src={src} name={name} onRetry={onRetry} />
  }

  const waiting =
    status === "loading" ? "Loading…" : status === "buffering" ? "Buffering…" : null

  return (
    <div
      ref={rootRef}
      role="group"
      aria-label={`Player for ${name}`}
      tabIndex={0}
      onKeyDown={onKeyDown}
      className="flex h-full min-h-0 flex-col bg-background outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
    >
      <div
        data-part="stage"
        className="relative flex min-h-0 flex-1 flex-col items-center justify-center gap-3 overflow-hidden px-4"
        onClick={(event) => {
          if (!picture || event.target !== mediaRef.current) return
          rootRef.current?.focus()
          togglePlay()
        }}
      >
        {kind === "video" ? (
          <video
            ref={mediaRef}
            src={src}
            preload="metadata"
            playsInline
            className={picture ? "absolute inset-0 h-full w-full object-contain" : "hidden"}
            {...mediaEvents}
          />
        ) : (
          <audio ref={mediaRef} src={src} preload="metadata" {...mediaEvents} />
        )}
        {!picture && (
          <>
            <FileAudio className="size-10 text-muted-foreground" aria-hidden="true" />
            <span className="max-w-full truncate text-sm font-medium text-foreground">{name}</span>
          </>
        )}
        {kind === "video" && noPicture && (
          <>
            <p className="max-w-md text-center text-sm text-muted-foreground">
              {renderProse(
                prose`This browser plays the sound of ${chip(name)} but shows no picture: the file may hold only sound, or its picture may be in a format this browser has no decoder for. You can download it and open it in another program.`,
              )}
            </p>
            <ActionButton purpose="standard" size="md" icon={Download} href={src} download={name}>
              Download
            </ActionButton>
          </>
        )}
        {waiting !== null && (
          <span
            className={cn(
              picture && "relative rounded-md bg-background/90 px-3 py-2",
            )}
          >
            <LoadingSentence size="sm" announce>
              {waiting}
            </LoadingSentence>
          </span>
        )}
      </div>
      <div data-part="bar" className="flex shrink-0 flex-col gap-1 border-t px-3 pt-1 pb-2">
        {/* 24px tall with a mouse: its neighbours on that axis are the bar's top
            border 4px above, past which the picture starts, and the buttons 4px
            below. Under a finger it is 40px, and so are they. */}
        <PlayerRange
          label="Seek"
          value={Number.isFinite(duration) && duration > 0 ? time / duration : 0}
          loaded={loaded}
          valueMax={Number.isFinite(duration) ? duration : 0}
          valueNow={time}
          valueText={`${formatMediaTime(time, duration)} of ${formatMediaTime(duration, duration)}`}
          hoverLabel={(fraction) =>
            Number.isFinite(duration) ? formatMediaTime(fraction * duration, duration) : null
          }
          onPick={(fraction) => {
            if (Number.isFinite(duration)) seekTo(fraction * duration)
          }}
          onKeyDown={(event) => {
            if (event.key === "Home") seekTo(0)
            else if (event.key === "End" && Number.isFinite(duration)) seekTo(duration)
            else return
            event.preventDefault()
            event.stopPropagation()
          }}
          size="scrubber"
        />
        {/* The buttons and the volume slider are 28px tall with a mouse: their
            neighbours on that axis are the scrubber above, which keeps 4px clear,
            and the bar's edge below. On a phone and under a finger they are all
            40px, the row with them, so none reaches into the scrubber. */}
        <div className="flex h-7 items-center gap-2 max-md:h-10 pointer-coarse:h-10">
          <SimpleTooltip content={playLabel(status)}>
            <ActionButton
              iconOnly
              purpose="quiet"
              size="sm"
              icon={status === "ended" ? RotateCcw : status === "playing" || status === "buffering" ? Pause : Play}
              onClick={togglePlay}
            >
              {playLabel(status)}
            </ActionButton>
          </SimpleTooltip>
          <span className="text-xs whitespace-nowrap text-muted-foreground tabular-nums">
            {formatMediaTime(time, duration)} / {formatMediaTime(duration, duration)}
          </span>
          <div className="ml-auto flex items-center gap-2">
            <SimpleTooltip content={muted ? "Unmute" : "Mute"}>
              <ActionButton
                iconOnly
                purpose="quiet"
                size="sm"
                icon={muted || volume === 0 ? VolumeX : volume < 0.5 ? Volume1 : Volume2}
                onClick={toggleMute}
              >
                {muted ? "Unmute" : "Mute"}
              </ActionButton>
            </SimpleTooltip>
            {canSetVolume && (
              <div data-part="volume" className="w-24">
                <PlayerRange
                  label="Volume"
                  value={muted ? 0 : volume}
                  valueMax={100}
                  valueNow={Math.round((muted ? 0 : volume) * 100)}
                  valueText={`${Math.round((muted ? 0 : volume) * 100)}%`}
                  onPick={changeVolume}
                  onKeyDown={(event) => {
                    const by =
                      event.key === "ArrowRight" || event.key === "ArrowUp"
                        ? VOLUME_STEP
                        : event.key === "ArrowLeft" || event.key === "ArrowDown"
                          ? -VOLUME_STEP
                          : null
                    if (by === null) return
                    event.preventDefault()
                    event.stopPropagation()
                    stepVolumeBy(by)
                  }}
                  size="volume"
                />
              </div>
            )}
            <SpeedMenu rate={rate} onPick={changeRate} />
          </div>
        </div>
      </div>
    </div>
  )
}

function playLabel(status: PlayerStatus): string {
  if (status === "ended") return "Play again"
  return status === "playing" || status === "buffering" ? "Pause" : "Play"
}

function speedWords(rate: number): string {
  return `${rate}×`
}

function SpeedMenu({ rate, onPick }: { rate: number; onPick: (rate: number) => void }) {
  return (
    <span className="inline-flex">
      <DropdownMenu>
        <SimpleTooltip content="Playback speed">
          <DropdownMenuTrigger
            render={
              <ActionButton
                purpose="quiet"
                quietIn="controlStrip"
                size="sm"
                opensMenu
                aria-label={`Playback speed: ${speedWords(rate)}`}
              >
                {speedWords(rate)}
              </ActionButton>
            }
          />
        </SimpleTooltip>
        <DropdownMenuContent align="end" side="top">
          <DropdownMenuGroup>
            <DropdownMenuLabel>Playback speed</DropdownMenuLabel>
            {PLAYBACK_SPEEDS.map((speed) => (
              <DropdownMenuItem
                key={speed}
                aria-current={speed === rate ? "true" : undefined}
                onClick={() => onPick(speed)}
              >
                <Gauge />
                {speed === 1 ? `Normal (${speedWords(speed)})` : speedWords(speed)}
                {speed === rate && <Check className="ml-auto" />}
              </DropdownMenuItem>
            ))}
          </DropdownMenuGroup>
        </DropdownMenuContent>
      </DropdownMenu>
    </span>
  )
}

// One track the pointer and the keyboard move along: the scrubber, with what has
// loaded behind what has played, and the volume.
function PlayerRange({
  label,
  value,
  loaded,
  valueMax,
  valueNow,
  valueText,
  hoverLabel,
  onPick,
  onKeyDown,
  size,
}: {
  label: string
  // Where the value sits along the track, 0 to 1.
  value: number
  loaded?: number
  valueMax: number
  valueNow: number
  valueText: string
  hoverLabel?: (fraction: number) => string | null
  onPick: (fraction: number) => void
  onKeyDown: (event: React.KeyboardEvent<HTMLDivElement>) => void
  size: "scrubber" | "volume"
}) {
  const dragging = useRef(false)
  const [hover, setHover] = useState<number | null>(null)
  const percent = (fraction: number) => `${Math.round(fraction * 1000) / 10}%`
  function fractionOf(event: React.PointerEvent<HTMLDivElement>): number {
    return fractionAtPointer(event.clientX, event.currentTarget.getBoundingClientRect())
  }
  const hoverText = hover !== null && hoverLabel ? hoverLabel(hover) : null
  const track = useRef<HTMLDivElement>(null)
  // The tooltip stands over the point of the track under the pointer.
  const pointerSpot = useMemo(
    () => ({
      getBoundingClientRect: () => {
        const box = track.current?.getBoundingClientRect()
        const x = (box?.left ?? 0) + (hover ?? 0) * (box?.width ?? 0)
        const top = box?.top ?? 0
        const height = box?.height ?? 0
        return { x, y: top, left: x, right: x, top, bottom: top + height, width: 0, height, toJSON: () => ({}) }
      },
    }),
    [hover],
  )
  const slider = (
    <div
      ref={track}
      role="slider"
      tabIndex={0}
      aria-label={label}
      aria-valuemin={0}
      aria-valuemax={valueMax}
      aria-valuenow={valueNow}
      aria-valuetext={valueText}
      aria-orientation="horizontal"
      onKeyDown={onKeyDown}
      onPointerDown={(event) => {
        if (event.button !== 0) return
        event.currentTarget.setPointerCapture(event.pointerId)
        dragging.current = true
        onPick(fractionOf(event))
      }}
      onPointerMove={(event) => {
        const fraction = fractionOf(event)
        setHover(fraction)
        if (dragging.current) onPick(fraction)
      }}
      onPointerUp={(event) => {
        dragging.current = false
        event.currentTarget.releasePointerCapture(event.pointerId)
      }}
      onPointerCancel={() => {
        dragging.current = false
      }}
      onPointerLeave={() => setHover(null)}
      className={cn(
        "relative flex w-full cursor-pointer touch-none items-center rounded-sm outline-none select-none focus-visible:ring-2 focus-visible:ring-ring max-md:h-10 pointer-coarse:h-10",
        size === "scrubber" ? "h-6" : "h-7",
      )}
    >
      <div className="relative h-1 w-full overflow-hidden rounded-sm bg-muted">
        {loaded !== undefined && (
          <div
            data-part="loaded"
            className="absolute inset-y-0 left-0 bg-muted-foreground/40"
            style={{ width: percent(loaded) }}
          />
        )}
        <div
          data-part="played"
          className="absolute inset-y-0 left-0 bg-primary"
          style={{ width: percent(value) }}
        />
      </div>
      <div
        aria-hidden="true"
        className={cn(
          "pointer-events-none absolute top-1/2 size-3 -translate-x-1/2 -translate-y-1/2 rounded-full bg-primary",
          size === "volume" && "size-2.5",
        )}
        style={{ left: percent(value) }}
      />
    </div>
  )
  if (hoverLabel === undefined) return slider
  return (
    <TooltipProvider delay={0}>
      <Tooltip open={hoverText !== null}>
        <TooltipTrigger render={slider} />
        <TooltipContent anchor={pointerSpot}>
          <span className="tabular-nums">{hoverText}</span>
        </TooltipContent>
      </Tooltip>
    </TooltipProvider>
  )
}

// What the person reads when the player stops, and what they can do next.
function stoppedWords(trouble: PlayerTrouble, name: string): Prose {
  switch (trouble) {
    case "unplayable":
      return prose`This browser can’t play ${chip(name)}. It may be in a format the browser has no decoder for, or the file may be damaged. You can download it and open it in another program.`
    case "changed":
      return prose`${chip(name)} changed on disk while it was open, so it stopped. Retry to load it as it is now.`
    case "gone":
      return prose`${chip(name)} is gone: it was moved or deleted while it was open. Retry once it is back.`
    case "unreachable":
      return prose`dux could not be reached, so ${chip(name)} stopped loading. Check the connection to dux, then retry.`
    case "signedOut":
      return prose`This browser’s sign-in to dux ended, so ${chip(name)} stopped loading. Sign in again, then retry.`
  }
}

function Stopped({
  trouble,
  src,
  name,
  onRetry,
}: {
  trouble: PlayerTrouble | null
  src: string
  name: string
  onRetry: () => void
}) {
  if (trouble === null) {
    return (
      <div className="flex h-full items-center justify-center px-4">
        <LoadingSentence size="sm" announce>
          Checking the file…
        </LoadingSentence>
      </div>
    )
  }
  return (
    <div className="flex h-full flex-col items-center justify-center gap-3 px-4 text-center">
      <p className="max-w-md text-sm text-muted-foreground">{renderProse(stoppedWords(trouble, name))}</p>
      <div className="flex items-center gap-2">
        {trouble === "unplayable" && (
          <ActionButton purpose="standard" size="md" icon={Download} href={src} download={name}>
            Download
          </ActionButton>
        )}
        <RetryButton onRetry={onRetry} />
      </div>
    </div>
  )
}
