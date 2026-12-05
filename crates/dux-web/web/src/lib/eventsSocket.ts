import { browserId } from "./browserId"
import { getPreviousConnectionId, noteConnectionIdPending } from "./connection"
import { ReconnectingSocket } from "./reconnectingSocket"
import type { EventsClientMessage, EventsServerMessage } from "./types"

// Bounded by MAX_EVENT_TOPICS_PER_FRAME in crates/dux-web/src/server.rs (larger frames are rejected).
const MAX_EVENT_TOPICS_PER_FRAME = 64

// JSON events channel: tracks subscriptions, resends them on reconnect, and stays
// active while hidden so attention notifications still arrive.
export class EventsSocket extends ReconnectingSocket {
  // Full interest set (coarse and per-screen topics), re-sent on every reconnect.
  private readonly subscriptions = new Set<string>()

  onEvent: (ev: EventsServerMessage) => void = () => {}

  // Sorted for deterministic test assertions.
  get topics(): string[] {
    return [...this.subscriptions].sort()
  }

  // Marks connection id pending until `connected` arrives; `after` hands over the
  // prior connection's attachments and `browser` deduplicates tabs per browser.
  protected override openUrl(): string {
    noteConnectionIdPending()
    const params = [`browser=${encodeURIComponent(browserId())}`]
    const previous = getPreviousConnectionId()
    if (previous !== null) params.push(`after=${encodeURIComponent(previous)}`)
    const separator = this.url.includes("?") ? "&" : "?"
    return `${this.url}${separator}${params.join("&")}`
  }

  // Server-side subscriptions are per-connection, so every reopen resends the full set.
  protected onSocketOpen(): void {
    if (this.subscriptions.size > 0) {
      const topics = [...this.subscriptions]
      for (let i = 0; i < topics.length; i += MAX_EVENT_TOPICS_PER_FRAME) {
        this.sendRaw({
          subscribe: topics.slice(i, i + MAX_EVENT_TOPICS_PER_FRAME),
        })
      }
    }
  }

  protected handleMessage(event: MessageEvent): void {
    if (typeof event.data === "string") {
      this.handleText(event.data)
    }
  }

  private handleText(raw: string): void {
    let message: EventsServerMessage
    try {
      message = JSON.parse(raw) as EventsServerMessage
    } catch (err) {
      // Log the length but not the potentially large or sensitive frame body.
      console.warn(
        `[dux] events socket dropped an unparseable frame (${raw.length} chars)`,
        err,
      )
      return
    }
    if (typeof message.event === "string") {
      this.onEvent(message)
    }
  }

  subscribe(topics: string[]): void {
    const added: string[] = []
    for (const topic of topics) {
      if (!this.subscriptions.has(topic)) {
        this.subscriptions.add(topic)
        added.push(topic)
      }
    }
    if (added.length > 0) this.sendRaw({ subscribe: added })
  }

  unsubscribe(topics: string[]): void {
    const removed: string[] = []
    for (const topic of topics) {
      if (this.subscriptions.delete(topic)) removed.push(topic)
    }
    if (removed.length > 0) this.sendRaw({ unsubscribe: removed })
  }

  private sendRaw(message: EventsClientMessage): void {
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(JSON.stringify(message))
    }
  }
}
