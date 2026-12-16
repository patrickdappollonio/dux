// Tells the dux that started this OpenCode which conversation its tab shows.
// dux loads it into one launch through OPENCODE_CLI_CONFIG_CONTENT; outside
// such a launch it does nothing.
//
// Every 100 ms it checks the route on screen and, when it changes, writes a signed
// line as the terminal's icon name: "DUX1 opencode <pid> <ms> <id> 1 <mac>" for a
// conversation, "DUX1 opencode <pid> <ms> - 0 <mac>" for the home screen. <mac> is
// the first 32 hex digits of the SHA-256 of the text before it, ":" and the secret.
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
