import { describe, expect, it } from "vitest"

import { firstPasswordUnavailable, refusalSentence, storedNotInForceSentence } from "./authErrors"
import { readReply } from "./reply"

/** The sentence for an answer as the browser reads it: `body` is JSON, or text
 * when it is a string. */
async function sentence(
  status: number,
  body: Record<string, unknown> | string,
  action: string,
  headers: Record<string, string> = {},
): Promise<string> {
  const outcome = await readReply(
    new Response(typeof body === "string" ? body : JSON.stringify(body), { status, headers }),
    { change: true },
  )
  return refusalSentence(outcome, action)
}

describe("refusalSentence", () => {
  it("says the current password was wrong", async () => {
    expect(
      await sentence(403, { error: "wrong_current_password" }, "change the password", {
        "x-dux-reason": "forbidden",
      }),
    ).toBe("The current password is not right, so nothing was changed.")
  })

  it("says a weak password was refused, with zxcvbn's own feedback", async () => {
    const s = await sentence(
      400,
      {
        error: "weak_password",
        score: 1,
        feedback: {
          warning: "This is similar to a commonly used password.",
          suggestions: ["Add another word or two."],
        },
      },
      "change the password",
      { "x-dux-reason": "invalid" },
    )
    expect(s).toBe(
      "That password is too easy to guess, so dux refused it. This is similar to a commonly used password. Add another word or two.",
    )
  })

  it("names the minimum for a short password", async () => {
    const invalid = { "x-dux-reason": "invalid" }
    expect(
      await sentence(400, { error: "password_too_short", minimum_length: 14 }, "x", invalid),
    ).toBe("That password is too short: dux asks for at least 14 characters.")
    expect(await sentence(400, { error: "password_too_short" }, "x", invalid)).toBe(
      "That password is shorter than the minimum dux asks for.",
    )
  })

  it("explains blocked, broken and signed-out refusals in words", async () => {
    expect(
      await sentence(403, { error: "blocked" }, "x", { "x-dux-reason": "blocked" }),
    ).toContain("blocked_addresses")
    expect(
      await sentence(503, { error: "auth_config_invalid", detail: "d" }, "x", {
        "x-dux-reason": "auth-config-invalid",
      }),
    ).toContain("[server.auth]")
    expect(
      await sentence(401, { error: "auth_required" }, "x", { "x-dux-reason": "auth-required" }),
    ).toBe("Your session ended. Sign in again, then try once more.")
  })

  it("counts down a rate limit when the wait is known", async () => {
    expect(
      await sentence(
        429,
        { error: "rate_limited", retry_after: 7, from: "from this address" },
        "x",
        { "x-dux-reason": "rate-limited" },
      ),
    ).toBe("Too many sign-in attempts from this address. Try again in 7 seconds.")
    expect(await sentence(429, "", "x")).toBe(
      "Too many sign-in attempts. Wait a little, then try again.",
    )
  })

  it("names whose attempts a shared limit counts, never this address", async () => {
    expect(
      await sentence(
        429,
        { error: "rate_limited", retry_after: 30, from: "from the network" },
        "x",
        { "x-dux-reason": "rate-limited" },
      ),
    ).toBe("Too many sign-in attempts from the network. Try again in 30 seconds.")
  })

  it("reads a code with no reason beside it as nothing it knows", async () => {
    for (const [status, code] of [
      [403, "blocked"],
      [503, "auth_config_invalid"],
      [401, "auth_required"],
    ] as const) {
      expect(await sentence(status, { error: code }, "x")).toBe(
        `The request to x was answered with HTTP ${String(status)}.`,
      )
    }
  })

  it("reads no sign-in code from an answer with no reason, whatever its body says", async () => {
    const bodies: [number, Record<string, unknown>][] = [
      [403, { error: "wrong_current_password" }],
      [422, { error: "password_not_in_force" }],
      [400, { error: "weak_password", score: 1 }],
      [400, { error: "password_too_short", minimum_length: 14 }],
    ]
    for (const [status, body] of bodies) {
      expect(await sentence(status, body, "change the password")).toBe(
        `The request to change the password was answered with HTTP ${String(status)}.`,
      )
    }
  })

  it("never shows raw JSON for a code it does not know", async () => {
    const s = await sentence(500, { error: "something_new", x: 1 }, "sign out")
    expect(s).toBe("The request to sign out was answered with HTTP 500.")
    expect(s).not.toContain("{")
  })

  it("names dux as the one that refused only when the answer carries dux's reason", async () => {
    expect(
      await sentence(500, { error: "something_new" }, "sign out", { "x-dux-reason": "failed" }),
    ).toBe("dux refused to sign out (HTTP 500).")
  })

  it("passes a plain-text refusal through, and a server-written message", async () => {
    expect(await sentence(403, "cross-origin request rejected", "x")).toBe(
      "cross-origin request rejected",
    )
    expect(await sentence(500, { message: "Could not write config.toml." }, "x")).toBe(
      "Could not write config.toml.",
    )
  })

  it("never shows a JSON-looking text body even when it did not parse", async () => {
    expect(await sentence(500, '{"error":', "save")).toBe(
      "The request to save was answered with HTTP 500.",
    )
  })
})

describe("a password stored but not in force", () => {
  const server =
    "The new password is saved in config.toml, but dux cannot use it until these problems in that file are fixed: session_idle_seconds must be at least 1. Until then the old password stays in force."

  it("is a refusal in words: the server's sentence, which names the problems", async () => {
    expect(
      await sentence(
        422,
        { error: "password_not_in_force", message: server },
        "change the password",
        { "x-dux-reason": "refused", "x-dux-done": "file" },
      ),
    ).toBe(server)
  })

  it("still says what happened when the server gave no sentence", async () => {
    expect(
      await sentence(422, { error: "password_not_in_force" }, "change the password", {
        "x-dux-reason": "refused",
        "x-dux-done": "file",
      }),
    ).toBe(storedNotInForceSentence(null))
    expect(storedNotInForceSentence(null)).toContain("not in force")
  })

  it("leads with the fact for the toast, then the server's details", () => {
    const s = storedNotInForceSentence(server)
    expect(s.startsWith("The password was stored but is not in force.")).toBe(true)
    expect(s).toContain("session_idle_seconds")
  })
})

describe("firstPasswordUnavailable", () => {
  it("names where the first password can be set from", () => {
    expect(firstPasswordUnavailable(null)).toContain("`dux config set server.auth.password`")
  })

  it("adds the server's line when this device is treated as the network", () => {
    const reason = "`[server] tailscale` is `no`, so dux treats this device as the network."
    expect(firstPasswordUnavailable(reason)).toBe(`${firstPasswordUnavailable(null)} ${reason}`)
  })
})
