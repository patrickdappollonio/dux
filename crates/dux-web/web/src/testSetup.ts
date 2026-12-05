import { afterEach, beforeEach } from "vitest"

import { forgetHeldConnIds } from "./lib/ptyOwnership"
import { forgetTerminalRows } from "./lib/terminals"
import { takeFormErrors, watchFormErrors } from "./test/formErrors"

// Reset module-level connection-id and terminal-row caches between tests.
beforeEach(() => forgetHeldConnIds())
beforeEach(() => forgetTerminalRows())

// A field drawn with no name, or with its wiring dropped, fails the test that drew it.
watchFormErrors()
afterEach(() => {
  const found = takeFormErrors()
  if (found.length > 0) throw new Error(`A form field reported a development error:\n${found.join("\n")}`)
})
