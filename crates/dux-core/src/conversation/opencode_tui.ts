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
// No error of it may reach the person's screen, so every step is guarded.

import { Plugin } from "@opencode/plugin/tui"
import { createHash } from "node:crypto"

export default Plugin.define({
  id: "dux.conversation-report",
  setup(context) {
    try {
      const secret = process.env.DUX_REPORT_TOKEN
      if (!secret) return
      let last = ""
      const look = () => {
        try {
          const route = context.ui.router.current()
          let shown
          if (route?.type === "session" && typeof route.sessionID === "string") {
            shown = `${route.sessionID} 1`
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
})
