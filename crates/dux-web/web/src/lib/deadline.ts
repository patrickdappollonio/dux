// Aborts `run` and rejects with `DeadlineError` after `ms`, even if `run`
// ignores the signal (e.g. a server that accepts and hangs).

export class DeadlineError extends Error {
  constructor() {
    super("dux did not answer in time.")
    this.name = "DeadlineError"
  }
}

export function isDeadline(e: unknown): e is DeadlineError {
  return e instanceof DeadlineError
}

export async function withDeadline<T>(
  ms: number,
  run: (signal: AbortSignal) => Promise<T>,
): Promise<T> {
  const controller = new AbortController()
  let timer: ReturnType<typeof setTimeout> | undefined
  const expired = new Promise<never>((_resolve, reject) => {
    timer = setTimeout(() => {
      controller.abort()
      reject(new DeadlineError())
    }, ms)
  })
  try {
    return await Promise.race([run(controller.signal), expired])
  } catch (e) {
    if (controller.signal.aborted) throw new DeadlineError()
    throw e
  } finally {
    clearTimeout(timer)
  }
}
