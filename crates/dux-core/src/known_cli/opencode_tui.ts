// Tells the dux that started this OpenCode which conversation its tab shows, and
// what that conversation is doing. dux loads it into one launch through
// OPENCODE_CLI_CONFIG_CONTENT; outside such a launch it does nothing.
//
// Every 100 ms it checks the route on screen and, when it or the conversation's
// status changes, writes a signed line as the terminal's icon name:
// "DUX1 opencode <pid> <ms> <id> 1 status=<word> <mac>" for a conversation,
// "DUX1 opencode <pid> <ms> - 0 <mac>" for the home screen. <mac> is the first 32
// hex digits of the SHA-256 of the text before it, ":" and the secret.
//
// The status is that of the conversation and its subagents: permission or
// question while one waits for the person, working while one runs or a background
// command does, else how its last turn ended (finished, interrupted, failed), or
// idle before any turn ended. The word is left out when OpenCode cannot tell.
//
// OpenCode shows a notice for a plugin whose import fails or whose setup throws,
// so the file imports nothing at its top and every step is guarded.

export default {
  id: "dux.conversation-report",
  async setup(context) {
    try {
      const { createHash } = await import("node:crypto")
      const secret = process.env.DUX_REPORT_TOKEN
      if (!secret) return
      let last = ""
      const endings = {
        "session.execution.succeeded": "finished",
        "session.execution.interrupted": "interrupted",
        "session.execution.failed": "failed",
      }
      // How each session's last turn ended, from OpenCode's events: a session's
      // own outcome is not updated when a refusal ends its turn.
      const ended = new Map()
      try {
        context.data?.listen?.((event) => {
          try {
            const details = event?.details
            const id = details?.data?.sessionID
            if (typeof id !== "string") return
            if (details.type === "session.execution.started") ended.delete(id)
            else if (Object.hasOwn(endings, details.type)) ended.set(id, endings[details.type])
          } catch {}
        })
      } catch {}
      // The conversation a session belongs to: a subagent's names the top one's, a fork
      // its own. undefined until the session and its ancestors are loaded, and always
      // when OpenCode cannot tell a subagent's from its parent's: the tab keeps its own.
      const conversation = (id) => {
        const sessions = context.data?.session
        if (typeof sessions?.root !== "function" || typeof sessions?.get !== "function") return undefined
        if (!sessions.get(id)) return undefined
        const root = sessions.root(id)
        const top = sessions.get(root)
        return top && !top.parentID ? root : undefined
      }
      // What the conversation `root` and its subagents are doing; undefined when
      // OpenCode cannot tell.
      const status = (root) => {
        try {
          const sessions = context.data.session
          const waiting = (kind) => (id) => {
            const list = sessions[kind].list(id)
            return Array.isArray(list) && list.length > 0
          }
          if (typeof sessions.family !== "function" || typeof sessions.status !== "function") return undefined
          if (typeof sessions.permission?.list !== "function" || typeof sessions.form?.list !== "function") return undefined
          const family = [root, ...(sessions.family(root) ?? [])]
          if (family.some(waiting("permission"))) return "permission"
          if (family.some(waiting("form"))) return "question"
          const running = family.some((id) => sessions.status(id) === "running")
          const pending = typeof sessions.pending?.list === "function" && family.some(waiting("pending"))
          const jobs = context.data.job?.list?.(root)
          if (running || pending || (Array.isArray(jobs) && jobs.length > 0)) return "working"
          return ended.get(root) ?? "idle"
        } catch {
          return undefined
        }
      }
      const look = () => {
        try {
          const route = context.ui.router.current()
          let shown
          if (route?.type === "session" && typeof route.sessionID === "string") {
            const id = conversation(route.sessionID)
            if (!id) return
            const word = status(id)
            shown = word ? `${id} 1 status=${word}` : `${id} 1`
          } else if (route?.type === "home") {
            shown = "- 0"
          } else {
            return
          }
          if (shown === last) return
          last = shown
          const body = `DUX1 opencode ${process.pid} ${Date.now()} ${shown}`
          const mac = createHash("sha256").update(`${body}:${secret}`).digest("hex").slice(0, 32)
          process.stdout.write(`\u001b]1;${body} ${mac}\u0007`)
        } catch {}
      }
      look()
      const timer = setInterval(look, 100)
      timer.unref?.()
    } catch {}
  },
}
