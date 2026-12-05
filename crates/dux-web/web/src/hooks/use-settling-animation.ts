import * as React from "react"

/** Event handlers to spread onto the animated element so the hook sees
 *  animation start and cycle boundaries. */
export type SettlingAnimationHandlers = {
  onAnimationStart: (event: React.AnimationEvent) => void
  onAnimationIteration: (event: React.AnimationEvent) => void
  onAnimationEnd: (event: React.AnimationEvent) => void
}

function pageHidden(): boolean {
  return typeof document !== "undefined" && document.hidden
}

function findAnimation(el: Element, name: string): Animation | undefined {
  if (typeof el.getAnimations !== "function") return undefined
  return el.getAnimations().find((a) => (a as CSSAnimation).animationName === name)
}

/** Keeps `running` true after `active` turns false until `animationName` finishes its current
 *  iteration. Put `attach`, `handlers`, and the animation class on the same element. */
export function useSettlingAnimation<T extends Element>(
  active: boolean,
  animationName: string,
): {
  running: boolean
  attach: (el: T | null) => void
  handlers: SettlingAnimationHandlers
} {
  // A callback ref kept in state, so the effects below re-run for a new element.
  const [el, setEl] = React.useState<T | null>(null)
  const [started, setStarted] = React.useState(false)
  const [settling, setSettling] = React.useState(false)
  const [prevActive, setPrevActive] = React.useState(active)

  let settlingNow = settling
  if (active !== prevActive) {
    setPrevActive(active)
    settlingNow = !active && started && !pageHidden()
    setSettling(settlingNow)
  }
  const running = active || settlingNow
  if (!running && started) {
    setStarted(false)
    setSettling(false)
  }

  // React has no onAnimationCancel prop, so listen natively.
  React.useEffect(() => {
    if (!el) return
    const onCancel = (event: Event) => {
      if ((event as AnimationEvent).animationName !== animationName) return
      // Moving an element in the DOM cancels and restarts its animation; keep tracking.
      if (el.isConnected && findAnimation(el, animationName)) return
      setStarted(false)
      setSettling(false)
    }
    el.addEventListener("animationcancel", onCancel)
    return () => el.removeEventListener("animationcancel", onCancel)
  }, [el, animationName])

  React.useLayoutEffect(() => {
    if (!settlingNow) return
    let live = true
    const finish = () => {
      if (live) setSettling(false)
    }
    const onVisibility = () => {
      if (pageHidden()) finish()
    }
    document.addEventListener("visibilitychange", onVisibility)
    const cleanupVisibility = () =>
      document.removeEventListener("visibilitychange", onVisibility)

    if (!el || typeof el.getAnimations !== "function") {
      // No Web Animations API: the boundary event handler ends the settle.
      return () => {
        live = false
        cleanupVisibility()
      }
    }
    const animation = el
      .getAnimations()
      .find((a) => (a as CSSAnimation).animationName === animationName)
    const effect = animation?.effect
    if (!animation || !effect) {
      finish()
      return cleanupVisibility
    }
    const { currentIteration } = effect.getComputedTiming()
    const iterations = (currentIteration ?? 0) + 1
    const landing = { start: animation.startTime, iterations }
    let shortened: AnimationEffect = effect
    shortened.updateTiming({ iterations })
    const follow = (followed: Animation) => {
      followed.finished.then(finish, () => adopt(followed))
    }
    const adopt = (cancelled: Animation) => {
      if (!live) return
      const replacement = el.isConnected ? findAnimation(el, animationName) : undefined
      if (!replacement?.effect || replacement === cancelled) {
        finish()
        return
      }
      shortened = replacement.effect
      shortened.updateTiming({ iterations: landing.iterations })
      if (landing.start !== null) replacement.startTime = landing.start
      follow(replacement)
    }
    follow(animation)
    return () => {
      live = false
      cleanupVisibility()
      // Resuming keeps this same animation looping from where it is. On a stop
      // the class is leaving in this same commit, which cancels it anyway.
      shortened.updateTiming({ iterations: Infinity })
    }
  }, [el, settlingNow, animationName])

  const onAnimationStart = React.useCallback(
    (event: React.AnimationEvent) => {
      if (event.animationName === animationName) setStarted(true)
    },
    [animationName],
  )
  const onBoundary = React.useCallback(
    (event: React.AnimationEvent) => {
      if (event.animationName !== animationName) return
      // With the Web Animations API the finish owns the stop; a boundary event
      // is handled a task late and would cut the next iteration's first frame.
      if (typeof event.currentTarget.getAnimations === "function") return
      setSettling(false)
    },
    [animationName],
  )

  const handlers = React.useMemo(
    () => ({
      onAnimationStart,
      onAnimationIteration: onBoundary,
      onAnimationEnd: onBoundary,
    }),
    [onAnimationStart, onBoundary],
  )
  return { running, attach: setEl, handlers }
}
