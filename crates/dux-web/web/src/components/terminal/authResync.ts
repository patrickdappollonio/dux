/** Re-asserts terminal size after re-sign-in for sockets that stayed open
 * (resizes while signed out are dropped); routes through the resize coordinator so ownership rules still apply. */

import { onAuthOpen } from "@/lib/authGate"

export function resyncOnSignIn(deps: {
  isOpen: () => boolean
  resync: () => void
}): () => void {
  return onAuthOpen(() => {
    if (deps.isOpen()) deps.resync()
  })
}
