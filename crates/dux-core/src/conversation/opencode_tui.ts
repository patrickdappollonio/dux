// Tells the dux that started this OpenCode which conversation its tab shows.
// dux writes this file and loads it into one launch through
// OPENCODE_CLI_CONFIG_CONTENT; outside such a launch it does nothing.
//
// Every 100 ms it looks at the route on screen. When it changes, it writes a
// signed line as the terminal's icon name: a conversation is
// "DUX1 opencode <pid> <ms> <id> 1 <mac>", the home screen
// "DUX1 opencode <pid> <ms> - 0 <mac>", and <mac> is the first 32 hex digits
// of the SHA-256 of the text before it, ":" and the launch's secret.
//
// No error of it may reach the person's screen. OpenCode shows a notice for a
// plugin whose import fails or whose setup throws, so the file imports nothing
// at its top and every step is guarded.

export default {
  id: "dux.conversation-report",
  async setup(context) {
    try {
      const { createHash } = await import("node:crypto")
      const secret = process.env.DUX_REPORT_TOKEN
      if (!secret) return
      let last = ""
      // The conversation a session on screen belongs to: a subagent's session,
      // at any depth, names the top one's; a fork names its own. undefined
      // until OpenCode has loaded the session and every session above it,
      // which takes up to some hundred ms, and always undefined in an OpenCode
      // that does not offer what tells a subagent's session from its parent's,
      // so the tab keeps the conversation it has.
      const conversation = (id) => {
        const sessions = context.data?.session
        if (typeof sessions?.root !== "function" || typeof sessions?.get !== "function") return undefined
        if (!sessions.get(id)) return undefined
        const root = sessions.root(id)
        const top = sessions.get(root)
        return top && !top.parentID ? root : undefined
      }
      const look = () => {
        try {
          const route = context.ui.router.current()
          let shown
          if (route?.type === "session" && typeof route.sessionID === "string") {
            const id = conversation(route.sessionID)
            if (!id) return
            shown = `${id} 1`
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
