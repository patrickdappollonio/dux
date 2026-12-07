import { describe, expect, it } from "vitest"

import {
  MAX_NAMED_FILES,
  TERMINAL_PASTE_FORM,
  attachmentCharLimitFor,
  dragDropPasteFor,
  dragDropPasteFormFor,
  dropRefusalReason,
  dropToastFor,
  pasteExceedsAttachmentLimit,
  pastePayload,
  preDropRefusal,
  refusedReasonList,
  type ConfiguredDropPaste,
  type DragDropPasteForm,
  type DropOutcome,
  type DropPasteProfile,
} from "./fileDrop"
import { chip, proseText } from "./prose"

const ALL_FORMS: readonly DragDropPasteForm[] = [
  "bare",
  "single_quoted",
  "double_quoted",
  "backslash_escaped",
]

/// What the server publishes for CONFIG, keyed by provider name, written the
/// short way: a form name, or a `[form, command]` pair when the test cares which
/// CLI the block runs.
function published(
  byProvider: Record<string, string | [string, string]> | undefined,
): ConfiguredDropPaste {
  if (byProvider === undefined) return undefined
  return Object.fromEntries(
    Object.entries(byProvider).map(([name, v]) =>
      typeof v === "string"
        ? [name, { form: v, command_name: name }]
        : [name, { form: v[0], command_name: v[1] }],
    ),
  )
}

/// What a LIVE tab launched with, as the spine carries it on the tab.
function launched(form: string, command_name = "codex"): DropPasteProfile {
  return { form, command_name }
}

const agent = { kind: "agent" as const }
const terminal = { kind: "terminal" as const }

function sent(
  name: string,
  saved = name,
  folderLabel = "~/code/app",
): DropOutcome {
  return {
    kind: "sent",
    requestedName: name,
    savedName: saved,
    path: `/home/p/code/app/${saved}`,
    folderLabel,
  }
}

function notSent(
  name: string,
  saved = name,
  folderLabel = "~/code/app",
  reason = "the connection dropped",
): DropOutcome {
  return {
    kind: "saved-not-sent",
    requestedName: name,
    savedName: saved,
    path: `/home/p/code/app/${saved}`,
    folderLabel,
    reason,
  }
}

/// The awkward inputs every form is measured against: a plain path, a space, an
/// apostrophe, a double quote, a dollar, a backtick and a backslash. One constant
/// so no form is quietly tested on an easier set than another.
const AWKWARD = {
  plain: "/home/p/shot.png",
  space: "/home/p/Web App/shot.png",
  apostrophe: "/home/p/Bob's app/shot.png",
  doubleQuote: '/home/p/it"s/shot.png',
  dollar: "/home/p/$(rm -rf ~)/shot.png",
  backtick: "/home/p/`whoami`/shot.png",
  backslash: "/home/p/a\\b/shot.png",
}

/// The word separators the real lexer uses, and no others. Exactly three
/// characters: a space, a tab and a newline. Notably NOT a carriage return, a
/// vertical tab, a form feed or a non-breaking space, all of which are ordinary
/// characters that live INSIDE a word.
const WORD_SEPARATORS = " \t\n"

/// A hand-written POSIX shell lexer, just enough to answer the ONE question the
/// receiving CLI actually asks: does this text come out as exactly one word?
///
/// Written here rather than pulled in as a dependency, because the property under
/// test is small and a dependency would move the thing being tested out of the
/// repository. What it is a model OF is not "POSIX in general" but one specific
/// program: `shlex` 1.3.0's `Shlex` iterator (`src/bytes.rs`), which is what Codex
/// pins and therefore the only lexer whose answer matters here. It mirrors that
/// source arm for arm:
///
///   - a backslash-newline pair is REMOVED, inside double quotes and out;
///   - `#` starts a comment, but only where a word would start;
///   - the separators are exactly space, tab and newline, not JavaScript's `\s`,
///     which also splits on a carriage return, a form feed, a vertical tab and
///     every Unicode space, none of which the real lexer splits on;
///   - a trailing backslash and an unclosed quote are ERRORS (`had_error`, which
///     makes `shlex::split` return `None`), which this models by throwing.
///
/// None of those could change an answer for the paths dux actually sends,
/// because dux refuses a newline or a tab in a path. They are modelled anyway:
/// the value of this function is entirely in being a faithful model.
///
/// One deliberate divergence: `shlex::bytes::Shlex` walks BYTES, and this walks
/// Unicode code points. Every character it gives meaning to is ASCII, so the two
/// agree on any valid UTF-8 input, and code points are what a JavaScript test can
/// honestly assert on.
///
/// Returns the tokens, so a test can assert both the count AND that the one token
/// is the original path rather than merely some single word.
function posixLex(input: string): string[] {
  const chars = [...input]
  let i = 0
  const next = (): string | undefined => (i < chars.length ? chars[i++] : undefined)

  // `Shlex::parse_single`: everything is literal until the closing quote.
  function parseSingle(): string {
    let out = ""
    for (;;) {
      const c = next()
      if (c === undefined) throw new Error("input ended inside a single-quoted string")
      if (c === "'") return out
      out += c
    }
  }

  // `Shlex::parse_double`: a backslash gives meaning to `"`, `\`, `$` and a
  // backtick, ERASES a following newline, and in front of anything else is kept
  // along with the character it failed to escape.
  function parseDouble(): string {
    let out = ""
    for (;;) {
      const c = next()
      if (c === undefined) throw new Error("input ended inside a double-quoted string")
      if (c === '"') return out
      if (c !== "\\") {
        out += c
        continue
      }
      const escaped = next()
      if (escaped === undefined) {
        throw new Error("input ended inside a double-quoted string")
      }
      if ('"\\$`'.includes(escaped)) out += escaped
      else if (escaped !== "\n") out += `\\${escaped}`
    }
  }

  // `Shlex::parse_word`.
  function parseWord(first: string): string {
    let ch: string | undefined = first
    let out = ""
    for (;;) {
      if (ch === '"') out += parseDouble()
      else if (ch === "'") out += parseSingle()
      else if (ch === "\\") {
        const escaped = next()
        if (escaped === undefined) {
          throw new Error("input ended right after an unescaped backslash")
        }
        // A backslash-newline pair is a line continuation and contributes
        // NOTHING; whatever else follows a backslash is preserved.
        if (escaped !== "\n") out += escaped
      } else if (WORD_SEPARATORS.includes(ch)) break
      else out += ch
      ch = next()
      if (ch === undefined) break
    }
    return out
  }

  const tokens: string[] = []
  // `<Shlex as Iterator>::next`, called until it stops yielding.
  for (;;) {
    let ch = next()
    if (ch === undefined) return tokens
    // Skip leading separators and any whole comment. A `#` is a comment opener
    // ONLY here, at the position a word would start; inside a word it is an
    // ordinary character (there is no `#` arm in `parse_word`).
    for (;;) {
      if (WORD_SEPARATORS.includes(ch)) {
        // Nothing to do; fall through to reading the next character.
      } else if (ch === "#") {
        for (;;) {
          const c = next()
          if (c === undefined || c === "\n") break
        }
      } else break
      const c = next()
      if (c === undefined) return tokens
      ch = c
    }
    tokens.push(parseWord(ch))
  }
}

describe("posixLex (the check the quoting tests lean on)", () => {
  // A checker nobody checks proves nothing about the thing it checks, so pin its
  // behaviour on cases whose answer is not in doubt. Every expectation below was
  // read off `shlex` 1.3.0's `src/bytes.rs`, the lexer Codex pins.
  it("splits on unquoted whitespace and keeps quoted runs whole", () => {
    expect(posixLex("a b")).toEqual(["a", "b"])
    expect(posixLex("'a b'")).toEqual(["a b"])
    expect(posixLex('"a b"')).toEqual(["a b"])
    expect(posixLex("a\\ b")).toEqual(["a b"])
  })

  it("treats a dollar and a backtick as ordinary characters, because it lexes", () => {
    expect(posixLex('"$x`y`"')).toEqual(["$x`y`"])
    expect(posixLex("'$x`y`'")).toEqual(["$x`y`"])
  })

  it("unescapes only the four characters a double quote gives meaning to", () => {
    expect(posixLex('"a\\"b"')).toEqual(['a"b'])
    expect(posixLex('"a\\\\b"')).toEqual(["a\\b"])
    expect(posixLex('"a\\$b"')).toEqual(["a$b"])
    expect(posixLex('"a\\`b"')).toEqual(["a`b"])
    // Anything else keeps BOTH the backslash and the character after it.
    expect(posixLex('"a\\nb"')).toEqual(["a\\nb"])
  })

  it("starts a comment at a `#` that begins a word, and nowhere else", () => {
    expect(posixLex("#x")).toEqual([])
    expect(posixLex("a #b")).toEqual(["a"])
    expect(posixLex("#c\na")).toEqual(["a"])
    // Inside a word it is an ordinary character, and quoting it makes it one
    // even at the start.
    expect(posixLex("a#b")).toEqual(["a#b"])
    expect(posixLex("'#x'")).toEqual(["#x"])
  })

  it("removes a backslash-newline pair entirely, quoted or not", () => {
    expect(posixLex("a\\\nb")).toEqual(["ab"])
    expect(posixLex('"a\\\nb"')).toEqual(["ab"])
  })

  it("separates on a space, a tab and a newline, and on nothing else", () => {
    expect(posixLex("a\tb\nc d")).toEqual(["a", "b", "c", "d"])
    // A carriage return, a vertical tab, a form feed and a non-breaking space
    // are ordinary characters, though JavaScript's `\s` matches all four.
    expect(posixLex("a\rb")).toEqual(["a\rb"])
    expect(posixLex("a\u000bb")).toEqual(["a\u000bb"])
    expect(posixLex("a\fb")).toEqual(["a\fb"])
    expect(posixLex("a\u00a0b")).toEqual(["a\u00a0b"])
  })

  it("errors rather than guessing when the input ends mid-token", () => {
    // The real lexer sets `had_error`, throws out the last token and stops,
    // which makes `shlex::split` return `None`. Throwing is how that is modelled
    // here: an answer would be a fiction.
    expect(() => posixLex("a\\")).toThrow()
    expect(() => posixLex("'a")).toThrow()
    expect(() => posixLex('"a')).toThrow()
    expect(() => posixLex('"a\\')).toThrow()
  })

  it("yields an empty token for an empty quoted string", () => {
    expect(posixLex("''")).toEqual([""])
    expect(posixLex('""')).toEqual([""])
  })
})

describe("pastePayload", () => {
  /// Every form ends the same way, and that ending is load-bearing: a newline
  /// SUBMITS in these tools, so a file arriving with an automatic submit would
  /// fire a half-written prompt.
  function expectTrailer(payload: string) {
    expect(payload.endsWith(" ")).toBe(true)
    expect(payload).not.toContain("\n")
    expect(payload).not.toContain("\r")
  }

  describe("bare", () => {
    it("adds nothing at all, to anything", () => {
      for (const path of Object.values(AWKWARD)) {
        expect(pastePayload(path, "bare")).toBe(`${path} `)
      }
    })

    it("keeps the one trailing space and no newline", () => {
      expectTrailer(pastePayload(AWKWARD.space, "bare"))
    })
  })

  describe("single_quoted", () => {
    it("produces the exact expected string for each awkward input", () => {
      // Inside POSIX single quotes nothing is special, so the dollar, the
      // backtick, the double quote and the backslash all come out untouched.
      // Only the apostrophe is handled, by closing, escaping and reopening.
      expect(pastePayload(AWKWARD.plain, "single_quoted")).toBe(
        "'/home/p/shot.png' ",
      )
      expect(pastePayload(AWKWARD.space, "single_quoted")).toBe(
        "'/home/p/Web App/shot.png' ",
      )
      expect(pastePayload(AWKWARD.apostrophe, "single_quoted")).toBe(
        "'/home/p/Bob'\\''s app/shot.png' ",
      )
      expect(pastePayload(AWKWARD.doubleQuote, "single_quoted")).toBe(
        `'/home/p/it"s/shot.png' `,
      )
      expect(pastePayload(AWKWARD.dollar, "single_quoted")).toBe(
        "'/home/p/$(rm -rf ~)/shot.png' ",
      )
      expect(pastePayload(AWKWARD.backtick, "single_quoted")).toBe(
        "'/home/p/`whoami`/shot.png' ",
      )
      expect(pastePayload(AWKWARD.backslash, "single_quoted")).toBe(
        "'/home/p/a\\b/shot.png' ",
      )
    })

    it("lexes to exactly ONE token, which is the path, for every input", () => {
      // This is the property Codex actually requires: it accepts a pasted path
      // only when POSIX lexing yields a single token. Asserted on the payload
      // MINUS its trailing space, since that space is the separator dux adds
      // after the path and is not part of it.
      for (const path of Object.values(AWKWARD)) {
        const quoted = pastePayload(path, "single_quoted").slice(0, -1)
        expect(posixLex(quoted)).toEqual([path])
      }
    })

    it("keeps the one trailing space and no newline", () => {
      expectTrailer(pastePayload(AWKWARD.apostrophe, "single_quoted"))
    })
  })

  describe("double_quoted", () => {
    it("produces the exact expected string for each awkward input", () => {
      // All FOUR characters a double quote gives meaning to are escaped: the
      // quote, the backslash, the dollar and the backtick. Escaping the dollar
      // and the backtick is lossless: shell lexing turns `\$` back into `$` and
      // the backslash-backtick pair back into a backtick, so the form is safe
      // even in front of something that EVALUATES rather than lexes.
      expect(pastePayload(AWKWARD.plain, "double_quoted")).toBe(
        `"/home/p/shot.png" `,
      )
      expect(pastePayload(AWKWARD.space, "double_quoted")).toBe(
        `"/home/p/Web App/shot.png" `,
      )
      expect(pastePayload(AWKWARD.apostrophe, "double_quoted")).toBe(
        `"/home/p/Bob's app/shot.png" `,
      )
      expect(pastePayload(AWKWARD.doubleQuote, "double_quoted")).toBe(
        `"/home/p/it\\"s/shot.png" `,
      )
      expect(pastePayload(AWKWARD.dollar, "double_quoted")).toBe(
        `"/home/p/\\$(rm -rf ~)/shot.png" `,
      )
      expect(pastePayload(AWKWARD.backtick, "double_quoted")).toBe(
        '"/home/p/\\`whoami\\`/shot.png" ',
      )
      expect(pastePayload(AWKWARD.backslash, "double_quoted")).toBe(
        `"/home/p/a\\\\b/shot.png" `,
      )
    })

    it("escapes the dollar and the backtick LOSSLESSLY, which is why it may", () => {
      // The whole correction in one assertion: the escaped payload lexes back to
      // the byte-for-byte original path. Nothing is added to what the CLI reads,
      // so there was never a cost to weigh against the safety.
      for (const path of [AWKWARD.dollar, AWKWARD.backtick]) {
        const quoted = pastePayload(path, "double_quoted").slice(0, -1)
        expect(quoted).toContain("\\")
        expect(posixLex(quoted)).toEqual([path])
      }
    })

    it("lexes to exactly ONE token, which is the path, for every input", () => {
      for (const path of Object.values(AWKWARD)) {
        const quoted = pastePayload(path, "double_quoted").slice(0, -1)
        expect(posixLex(quoted)).toEqual([path])
      }
    })

    it("keeps the one trailing space and no newline", () => {
      expectTrailer(pastePayload(AWKWARD.doubleQuote, "double_quoted"))
    })
  })

  describe("backslash_escaped", () => {
    it("produces the exact expected string for each awkward input", () => {
      expect(pastePayload(AWKWARD.plain, "backslash_escaped")).toBe(
        "/home/p/shot.png ",
      )
      expect(pastePayload(AWKWARD.space, "backslash_escaped")).toBe(
        "/home/p/Web\\ App/shot.png ",
      )
      expect(pastePayload(AWKWARD.apostrophe, "backslash_escaped")).toBe(
        "/home/p/Bob\\'s\\ app/shot.png ",
      )
      expect(pastePayload(AWKWARD.doubleQuote, "backslash_escaped")).toBe(
        '/home/p/it\\"s/shot.png ',
      )
      expect(pastePayload(AWKWARD.dollar, "backslash_escaped")).toBe(
        "/home/p/\\$\\(rm\\ -rf\\ \\~\\)/shot.png ",
      )
      expect(pastePayload(AWKWARD.backtick, "backslash_escaped")).toBe(
        "/home/p/\\`whoami\\`/shot.png ",
      )
      expect(pastePayload(AWKWARD.backslash, "backslash_escaped")).toBe(
        "/home/p/a\\\\b/shot.png ",
      )
    })

    it("lexes to exactly ONE token, which is the path, for every input", () => {
      // Same single-token property Codex requires for this form.
      for (const path of Object.values(AWKWARD)) {
        const escaped = pastePayload(path, "backslash_escaped").slice(0, -1)
        expect(posixLex(escaped)).toEqual([path])
      }
    })

    it("leaves a non-ASCII path alone rather than escaping every codepoint", () => {
      // Over-escaping is a no-op to a lexer but not to a reader, and the users
      // most likely to have such a path are exactly the ones it would hurt.
      expect(pastePayload("/tmp/スクリーンショット.png", "backslash_escaped")).toBe(
        "/tmp/スクリーンショット.png ",
      )
    })

    it("keeps the one trailing space and no newline", () => {
      expectTrailer(pastePayload(AWKWARD.space, "backslash_escaped"))
    })
  })
})

describe("dragDropPasteFormFor", () => {
  const forms = published({
    claude: "bare",
    codex: "single_quoted",
    opencode: "bare",
  })
  const running = (provider: string | undefined) =>
    ({ kind: "agent", launched: undefined, provider }) as const

  it("uses the form the server published for the running provider", () => {
    expect(dragDropPasteFormFor(forms, running("codex"))).toBe("single_quoted")
    expect(dragDropPasteFormFor(forms, running("claude"))).toBe("bare")
  })

  it("prefers the form THIS TAB launched with over the provider's current one", () => {
    // The scenario a provider-keyed answer cannot serve. Two live tabs of one
    // provider, launched either side of a config edit: they report the same
    // provider name and need different forms. Each tab carries what it launched
    // with on the spine, and the pane resolves from its own tab.
    //
    // This is also why the launched form WINS rather than merely filling a gap.
    // If the current config value won, both tabs would resolve to it again and
    // publishing per tab would buy nothing. A config edit takes effect on the
    // tab's next launch.
    const config = published({ codex: "backslash_escaped" })
    expect(
      dragDropPasteFormFor(config, {
        kind: "agent",
        launched: launched("single_quoted"),
        provider: "codex",
      }),
    ).toBe("single_quoted")
    expect(
      dragDropPasteFormFor(config, {
        kind: "agent",
        launched: launched("backslash_escaped"),
        provider: "codex",
      }),
    ).toBe("backslash_escaped")
  })

  it("answers for a tab whose provider config no longer names", () => {
    // The user renamed or deleted `[providers.codex-nightly]` while the tab was
    // still running it. The provider map cannot answer and `bare` is the form
    // codex silently ignores, so the launched entry is the only truth left.
    expect(
      dragDropPasteFormFor(published({}), {
        kind: "agent",
        launched: launched("single_quoted"),
        provider: "codex-nightly",
      }),
    ).toBe("single_quoted")
  })

  it("falls back to the provider map for a tab with no live process", () => {
    // A dormant tab, or one whose launch has not reached this client yet. It
    // will launch with whatever config says now, so that is the right answer.
    expect(
      dragDropPasteFormFor(published({ codex: "single_quoted" }), {
        kind: "agent",
        launched: undefined,
        provider: "codex",
      }),
    ).toBe("single_quoted")
  })

  it("falls back to the provider map for a tab the server sent as null", () => {
    // The server sends `drop_paste: null`, not undefined, for a tab with no
    // live process. Treating null as a launched profile would make the pane
    // paste `bare`, which codex ignores.
    expect(
      dragDropPasteFormFor(published({ codex: "single_quoted" }), {
        kind: "agent",
        launched: null,
        provider: "codex",
      }),
    ).toBe("single_quoted")
  })

  it("falls back to bare for a launched form name it does not recognize", () => {
    expect(
      dragDropPasteFormFor(published({ codex: "single_quoted" }), {
        kind: "agent",
        launched: launched("nonsense"),
        provider: "codex",
      }),
    ).toBe("bare")
  })

  it("falls back to bare for a provider the server said nothing about", () => {
    // A provider the user added themselves, an older server that does not send
    // the map at all, and a tab whose provider is not known yet. Bare is the
    // do-nothing option.
    expect(dragDropPasteFormFor(forms, running("myagent"))).toBe("bare")
    expect(dragDropPasteFormFor(published(undefined), running("codex"))).toBe(
      "bare",
    )
    expect(dragDropPasteFormFor(forms, running(undefined))).toBe("bare")
  })

  it("falls back to bare for a form name it does not recognize", () => {
    // The server normalizes and warns once at config load, so this should not
    // arise; a client that trusted the string blindly would still be one config
    // typo from pasting the literal word into somebody's prompt.
    expect(
      dragDropPasteFormFor(published({ codex: "single-quoted" }), running("codex")),
    ).toBe("bare")
    expect(
      dragDropPasteFormFor(published({ codex: "file_url" }), running("codex")),
    ).toBe("bare")
  })

  it("recognizes all four shipped forms", () => {
    for (const form of ALL_FORMS) {
      expect(dragDropPasteFormFor(published({ p: form }), running("p"))).toBe(form)
    }
  })

  it("gives a TERMINAL the shell-safe form, and reads no provider at all", () => {
    // The correction. A terminal runs a SHELL, and that is precisely why its
    // path has to be quoted rather than left bare: dux permits a dollar, a
    // backtick, a space, a semicolon, a quote and parentheses in a destination
    // path, and a shell splits and substitutes every one of them the moment the
    // user presses Enter on the line the path was pasted into.
    expect(TERMINAL_PASTE_FORM).toBe("single_quoted")
    expect(dragDropPasteFormFor(forms, { kind: "terminal" })).toBe(
      "single_quoted",
    )
    // The target type gives a terminal no provider FIELD and no launched
    // profile, so no configuration of either can change this answer.
    expect(dragDropPasteFormFor(published({}), { kind: "terminal" })).toBe(
      "single_quoted",
    )
    expect(dragDropPasteFormFor(published(undefined), { kind: "terminal" })).toBe(
      "single_quoted",
    )
  })

  it("makes a shell-hostile path inert for a terminal", () => {
    // What "shell-safe" has to mean, asserted on the bytes rather than on the
    // form name: the payload lexes to exactly ONE word, and that word is the
    // path, so nothing in it is a command, a variable or an argument boundary.
    for (const path of [
      "/home/p/$(rm -rf ~)/shot.png",
      "/home/p/`whoami`/shot.png",
      "/home/p/Web App/shot.png",
      "/home/p/a;b/shot.png",
      "/home/p/Bob's app/shot.png",
      '/home/p/it"s/shot.png',
    ]) {
      const form = dragDropPasteFormFor(published(undefined), {
        kind: "terminal",
      })
      expect(posixLex(pastePayload(path, form).slice(0, -1))).toEqual([path])
    }
  })
})

describe("the attachment length limit", () => {
  // Measured from the receiving CLI's own source rather than assumed: codex's
  // `chat_composer.rs` compares `char_count > LARGE_PASTE_CHAR_THRESHOLD` (1000)
  // and, when it is over, files the paste away as generic large content BEFORE
  // it ever looks for an image path. So a long enough path is never attached,
  // and quoting, which adds characters, is what can push one over.

  const codexTab = {
    kind: "agent",
    launched: launched("single_quoted", "codex"),
    provider: "codex",
  } as const

  it("belongs to the CLI, so it follows codex onto every form", () => {
    // It is not keyed by FORM, which would be wrong in both directions: Codex
    // configured with any of the other three forms would escape the limit
    // entirely and dux would send an over-limit payload codex silently ignores.
    for (const form of ALL_FORMS) {
      const plan = dragDropPasteFor(published({ codex: form }), {
        kind: "agent",
        launched: undefined,
        provider: "codex",
      })
      expect(plan.form).toBe(form)
      expect(plan.charLimit).toBe(1000)
    }
  })

  it("follows the COMMAND, not the block name, in both directions", () => {
    // A provider's name is free text the user chooses, and the command it runs
    // is independent of it. Keyed by the NAME (which it was) the limit answered
    // for the wrong CLI both ways round: a real Codex under an alias got no
    // limit and was handed oversized paths it silently ignores, and an
    // unrelated CLI merely NAMED codex had valid long paths withheld from it.
    //
    // `[providers.myagent] command = "codex"` IS codex.
    expect(
      attachmentCharLimitFor(published({ myagent: ["bare", "codex"] }), {
        kind: "agent",
        launched: undefined,
        provider: "myagent",
      }),
    ).toBe(1000)
    // `[providers.codex] command = "something-else"` is NOT.
    expect(
      attachmentCharLimitFor(
        published({ codex: ["single_quoted", "something-else"] }),
        { kind: "agent", launched: undefined, provider: "codex" },
      ),
    ).toBe(null)
    // And the same holds for what a LIVE tab launched with, which is the
    // answer that actually applies to a running process.
    expect(
      attachmentCharLimitFor(published({}), {
        kind: "agent",
        launched: launched("bare", "codex"),
        provider: "myagent",
      }),
    ).toBe(1000)
    expect(
      attachmentCharLimitFor(published({}), {
        kind: "agent",
        launched: launched("single_quoted", "something-else"),
        provider: "codex",
      }),
    ).toBe(null)
  })

  it("identifies the CLI by its command's FILE NAME, so a full path works", () => {
    // `command` may be an absolute path, a relative one, or a bare name found
    // on PATH, and all three name the same CLI. The server compares on the file
    // name and publishes that, so this holds whichever way it is configured.
    for (const command of ["codex", "./codex", "/usr/local/bin/codex"]) {
      expect(
        attachmentCharLimitFor(published({ p: ["bare", command] }), {
          kind: "agent",
          launched: undefined,
          provider: "p",
        }),
        command,
      ).toBe(command === "codex" ? 1000 : null)
    }
  })

  it("gives a TERMINAL none, because a shell has none", () => {
    // The other direction of the same mistake. A terminal always uses the
    // shell-safe form, so keying by form made it inherit codex's composer limit,
    // and dux withheld a perfectly good path from a shell while telling the user
    // it was too long for "this agent", which is not what it was talking to.
    const plan = dragDropPasteFor(published({ codex: "single_quoted" }), {
      kind: "terminal",
    })
    expect(plan.form).toBe("single_quoted")
    expect(plan.charLimit).toBe(null)
    const huge = pastePayload(`/tmp/${"a".repeat(5_000)}`, plan.form)
    expect(pasteExceedsAttachmentLimit(huge, plan.charLimit)).toBe(false)
  })

  it("gives a CLI with no measured limit none", () => {
    // Only codex has been measured. A CLI dux ships that has not, and one the
    // user added themselves, both get no limit: guessing one would withhold
    // files a CLI would have taken.
    for (const provider of ["claude", "opencode", "copilot", "myagent"]) {
      expect(
        attachmentCharLimitFor(published({ [provider]: "bare" }), {
          kind: "agent",
          launched: undefined,
          provider,
        }),
      ).toBe(null)
    }
    // ...as does a tab with no live process whose provider the server said
    // nothing about, and one whose provider is not known yet.
    expect(
      attachmentCharLimitFor(published({}), {
        kind: "agent",
        launched: undefined,
        provider: "codex",
      }),
    ).toBe(null)
    expect(
      attachmentCharLimitFor(published({ codex: "single_quoted" }), {
        kind: "agent",
        launched: undefined,
        provider: undefined,
      }),
    ).toBe(null)
    expect(attachmentCharLimitFor(published({}), codexTab)).toBe(1000)
  })

  it("measures the FINAL payload, not the path on disk", () => {
    // A path of exactly 998 characters is comfortably under the limit. Its
    // single-quoted payload is 1001, because two quotes and the trailing space
    // are part of what gets pasted, and that is over.
    const path = `/tmp/${"a".repeat(993)}`
    expect([...path].length).toBe(998)
    const payload = pastePayload(path, "single_quoted")
    expect([...payload].length).toBe(1001)
    expect(pasteExceedsAttachmentLimit(payload, 1000)).toBe(true)
    // The same path bare is 999 characters and fits, which is the whole point:
    // the answer belongs to the payload and not to the file. (Same CLI, same
    // limit: only the quoting differs, and that is what pushes it over.)
    expect([...pastePayload(path, "bare")].length).toBe(999)
    expect(pasteExceedsAttachmentLimit(pastePayload(path, "bare"), 1000)).toBe(
      false,
    )
  })

  it("puts the boundary exactly where the CLI puts it", () => {
    // `char_count > 1000`, so 1000 fits and 1001 does not.
    expect(pasteExceedsAttachmentLimit("x".repeat(1000), 1000)).toBe(false)
    expect(pasteExceedsAttachmentLimit("x".repeat(1001), 1000)).toBe(true)
  })

  it("counts characters, not UTF-16 code units", () => {
    // An emoji is one character to the CLI and two units to JavaScript. Counting
    // units would refuse a payload the CLI would have accepted.
    const payload = "🙂".repeat(600)
    expect(payload.length).toBe(1200)
    expect([...payload].length).toBe(600)
    expect(pasteExceedsAttachmentLimit(payload, 1000)).toBe(false)
  })

  it("never refuses anything when there is no limit", () => {
    expect(pasteExceedsAttachmentLimit("x".repeat(100_000), null)).toBe(false)
  })
})

describe("the names a drop toast draws as chips", () => {
  const names = (t: { prose: readonly unknown[] }) =>
    t.prose.flatMap((s) => (typeof s === "string" ? [] : [(s as { name: string }).name]))

  it("chips the file and the folder of a single success, and spells the words as before", () => {
    const t = dropToastFor([sent("shot.png")], terminal)
    expect(names(t)).toEqual(["shot.png", "~/code/app"])
    expect(proseText(t.prose)).toBe(t.message)
  })

  it("chips a stranded file's name and its full path, the path the user must find", () => {
    const t = dropToastFor([notSent("a b.txt")], agent)
    expect(names(t)).toEqual(expect.arrayContaining(["a b.txt", "/home/p/code/app/a b.txt"]))
    expect(proseText(t.prose)).toBe(t.message)
  })

  it("chips both names of a rename and the refused file's name", () => {
    const refused: DropOutcome = {
      kind: "refused",
      requestedName: "big.iso",
      reason: "too large",
    }
    const t = dropToastFor([sent("x.png", "x-1.png"), refused], terminal)
    expect(names(t)).toEqual(expect.arrayContaining(["x.png", "x-1.png", "big.iso"]))
    expect(proseText(t.prose)).toBe(t.message)
  })
})

describe("dropToastFor", () => {
  it("names the file and the folder for a single success", () => {
    const t = dropToastFor([sent("shot.png")], terminal)
    expect(t.tone).toBe("success")
    expect(t.message).toContain("shot.png")
    expect(t.message).toContain("~/code/app")
  })

  it("names the folder an agent's file actually landed in, from the wire", () => {
    // The destination is the agent's UPLOAD folder, not its worktree root, and
    // the server already tells us which folder that is. A hardcoded phrase here
    // sent the user to a directory their file is not in.
    const t = dropToastFor([sent("shot.png", "shot.png", "~/wt/.dux/uploads")], agent)
    expect(t.tone).toBe("success")
    expect(t.message).toContain("~/wt/.dux/uploads")
    expect(t.message).not.toContain("worktree root")
  })

  it("gives a count rather than a list for several successes", () => {
    const t = dropToastFor(
      [sent("a.png"), sent("b.png"), sent("c.png")],
      terminal,
    )
    expect(t.tone).toBe("success")
    expect(t.message).toContain("3 files")
  })

  it("lists a rename as original and saved name, never as a count", () => {
    // A count tells the user something changed without telling them what the
    // file is now called, which defeats the point of reporting it at all.
    const t = dropToastFor([sent("shot.png", "shot-S-1.png")], terminal)
    expect(t.tone).toBe("success")
    expect(t.message).toContain("shot.png")
    expect(t.message).toContain("shot-S-1.png")
    expect(t.message).not.toMatch(/1 file renamed/)
  })

  it("falls back to naming the folder when there are too many renames to list", () => {
    const many = Array.from({ length: MAX_NAMED_FILES + 2 }, (_, i) =>
      sent(`shot${i}.png`, `shot${i}-S-1.png`),
    )
    const t = dropToastFor(many, terminal)
    expect(t.message).toContain("~/code/app")
    expect(t.message).not.toContain("shot0-S-1.png")
  })

  it("is an error when nothing was saved, and gives the reasons", () => {
    const t = dropToastFor(
      [
        {
          kind: "refused",
          requestedName: "big.png",
          reason: "over the size limit",
        },
      ],
      terminal,
    )
    expect(t.tone).toBe("error")
    expect(t.message).toContain("big.png")
    expect(t.message).toContain("over the size limit")
  })

  it("warns, naming the file and its FULL path, when a save could not be pasted", () => {
    // The user has to be able to reach the file by hand, so the full path is
    // required here and a shortened folder is not enough.
    const t = dropToastFor(
      [
        notSent(
          "shot.png",
          "shot.png",
          "~/code/app",
          "another device is driving this terminal",
        ),
      ],
      terminal,
    )
    expect(t.tone).toBe("warning")
    expect(t.message).toContain("/home/p/code/app/shot.png")
    expect(t.message).toContain("another device is driving this terminal")
  })

  it("lets the worse outcome win over successes, at every rung", () => {
    // A bad outcome must never be reported as a good one, so each rung is
    // checked MIXED with a success rather than alone.
    const stranded = notSent("b.png")
    const refused: DropOutcome = {
      kind: "refused",
      requestedName: "c.png",
      reason: "over the size limit",
    }

    expect(dropToastFor([sent("a.png"), stranded], terminal).tone).toBe(
      "warning",
    )
    expect(dropToastFor([sent("a.png"), refused], terminal).tone).toBe(
      "warning",
    )
    // Not-sent outranks refused: it is the one with a file the user now has to
    // find by hand.
    const both = dropToastFor([sent("a.png"), stranded, refused], terminal)
    expect(both.tone).toBe("warning")
    expect(both.message).toContain("/home/p/code/app/b.png")
    // ...and the refusal is still reported, because dropping it would leave the
    // user believing that file went somewhere.
    expect(both.message).toContain("c.png")
  })

  it("says what saved and what did not when refusals sit alongside successes", () => {
    const t = dropToastFor(
      [
        sent("a.png"),
        sent("b.png"),
        { kind: "refused", requestedName: "c.png", reason: "an unusable name" },
      ],
      terminal,
    )
    expect(t.tone).toBe("warning")
    expect(t.message).toContain("2 of 3")
    expect(t.message).toContain("c.png")
    expect(t.message).toContain("an unusable name")
  })

  it("reports every refusal reason it was given rather than a generic one", () => {
    for (const reason of [
      "over the size limit",
      "an unusable name",
      "the destination is not writable",
      "another device is driving this terminal",
    ]) {
      const t = dropToastFor(
        [{ kind: "refused", requestedName: "x.png", reason }],
        terminal,
      )
      expect(t.message).toContain(reason)
    }
  })

  // A refusal reason is the SERVER's own words and the server writes whole
  // sentences ("...Try the drop again shortly."), while dux's own reasons do
  // not end in a terminator. Both go through the same templates, so the
  // templates cannot assume either shape. They must not append a period
  // unconditionally, or the busy refusal would read "Try the drop again
  // shortly..".
  describe("punctuation around a reason that is already a sentence", () => {
    const serverSentence =
      "The server is already handling as many dropped files as it allows at once. Try the drop again shortly."

    it("never doubles the period when the only refusal ends in one", () => {
      const t = dropToastFor(
        [{ kind: "refused", requestedName: "x.png", reason: serverSentence }],
        terminal,
      )
      expect(t.message).not.toContain("..")
      expect(t.message).toContain("Try the drop again shortly.")
    })

    it("never doubles the period when a refusal is listed beside a saved file", () => {
      const t = dropToastFor(
        [
          sent("a.png"),
          { kind: "refused", requestedName: "x.png", reason: serverSentence },
        ],
        terminal,
      )
      expect(t.message).not.toContain("..")
      // A reason embedded in parentheses is a CLAUSE, so its own full stop is
      // dropped rather than left stranded before the closing bracket: the
      // template supplies the one that ends the sentence.
      expect(t.message).not.toContain(".)")
      expect(t.message).toContain("Try the drop again shortly).")
    })

    it("never doubles the period when several refusals are listed", () => {
      const t = dropToastFor(
        [
          { kind: "refused", requestedName: "x.png", reason: serverSentence },
          { kind: "refused", requestedName: "y.png", reason: serverSentence },
        ],
        terminal,
      )
      expect(t.message).not.toContain("..")
      expect(t.message).not.toContain(".)")
    })

    it("still terminates a reason that has no terminator of its own", () => {
      const t = dropToastFor(
        [{ kind: "refused", requestedName: "x.png", reason: "too big" }],
        terminal,
      )
      expect(t.message).toBe("Could not save x.png: too big.")
    })
  })

  describe("grouping files that share the same refusal sentence", () => {
    const switchedOff = [
      "File drop is switched off on this server. Set ",
      chip("[server] file_drop_max_bytes"),
      " in ",
      chip("config.toml"),
      " to a size in bytes and restart to turn it back on.",
    ]

    it("prints a shared refusal sentence once with its files named beside it, keeping chips", () => {
      const t = dropToastFor(
        ["a.png", "b.png", "c.png", "d.png", "e.png"].map((requestedName) => ({
          kind: "refused" as const,
          requestedName,
          reason: switchedOff,
        })),
        terminal,
      )
      expect(t.tone).toBe("error")
      expect(t.message.split("File drop is switched off on this server")).toHaveLength(2)
      expect(t.message).toBe(
        "Could not save any of the 5 dropped files. a.png, b.png, c.png, d.png, e.png " +
          "(File drop is switched off on this server. Set [server] file_drop_max_bytes in config.toml to a size in bytes and restart to turn it back on).",
      )
      const chips = t.prose.flatMap((s) => (typeof s === "string" ? [] : [s.name]))
      expect(chips).toEqual([
        "a.png",
        "b.png",
        "c.png",
        "d.png",
        "e.png",
        "[server] file_drop_max_bytes",
        "config.toml",
      ])
    })

    it("caps named files for a shared refusal at MAX_NAMED_FILES and counts the rest", () => {
      const many = Array.from({ length: MAX_NAMED_FILES + 2 }, (_, i) => ({
        kind: "refused" as const,
        requestedName: `f${i}.png`,
        reason: switchedOff,
      }))
      const t = dropToastFor(many, terminal)
      expect(t.message.split("File drop is switched off on this server")).toHaveLength(2)
      expect(t.message).toContain("f0.png, f1.png, f2.png, f3.png, f4.png and 2 more (File drop is switched off")
      expect(t.message).not.toContain("f5.png")
    })

    it("keeps distinct refusal sentences separate while grouping the ones that match", () => {
      const t = dropToastFor(
        [
          sent("ok.png"),
          { kind: "refused", requestedName: "a.png", reason: "too large." },
          { kind: "refused", requestedName: "b.png", reason: "an unusable name." },
          { kind: "refused", requestedName: "c.png", reason: "too large." },
        ],
        terminal,
      )
      expect(t.tone).toBe("warning")
      expect(t.message).toContain("Refused: a.png, c.png (too large); b.png (an unusable name).")
    })
  })
})

describe("a drop whose files did not all end the same way", () => {
  // Four properties of the outcome message:
  //
  //  - The saved-but-not-sent rung adds the rename note, so a mixed drop
  //    reports a.png -> a-1.png when the user has to find the file by hand.
  //  - Renames among the SENT files are kept even when something else was not
  //    sent.
  //  - Every upload's folder is reported, so two files in two folders do not
  //    read "Saved 2 files to ~/second".
  //  - Success does not say "pasted their paths", which dux cannot know: a
  //    take-over between the courtesy check and the socket frame makes the
  //    server drop it with no acknowledgement.
  const mixed: DropOutcome[] = [
    sent("a.png", "a-1.png", "~/first"),
    notSent("b.png", "b-1.png", "~/second"),
    { kind: "refused", requestedName: "c.png", reason: "over the size limit" },
  ]

  it("keeps every rename, whichever rung the toast lands on", () => {
    const t = dropToastFor(mixed, terminal)
    expect(t.tone).toBe("warning")
    expect(t.message).toContain("a.png was saved as a-1.png")
    expect(t.message).toContain("b.png was saved as b-1.png")
  })

  it("never claims one folder for files that went to two", () => {
    const t = dropToastFor(mixed, terminal)
    expect(t.message).toContain("a-1.png to ~/first")
    expect(t.message).toContain("b-1.png to ~/second")
    // The specific falsehood: a blanket "to <one folder>" clause.
    expect(t.message).not.toContain("Saved to ~/second,")
    expect(t.message).not.toMatch(/Saved \d+ files to ~\//)
  })

  it("still says the folder plainly when every file did go to one", () => {
    // The breakdown is for the case that needs it. One folder must not be
    // dressed up as a list.
    const t = dropToastFor(
      [sent("a.png", "a.png", "~/one"), sent("b.png", "b.png", "~/one")],
      terminal,
    )
    expect(t.message).toContain("Saved 2 files to ~/one")
    expect(t.message).not.toContain("did not all land together")
  })

  it("groups the breakdown by folder rather than listing every file", () => {
    const t = dropToastFor(
      [
        sent("a.png", "a.png", "~/one"),
        sent("b.png", "b.png", "~/one"),
        sent("c.png", "c.png", "~/two"),
      ],
      terminal,
    )
    expect(t.message).toContain("a.png and b.png to ~/one")
    expect(t.message).toContain("c.png to ~/two")
  })

  it("an agent's files share one folder and are never broken down", () => {
    // Every tab of one agent shares one worktree and therefore one upload
    // folder, so there is nothing to break down even though each outcome
    // carries a label of its own.
    const t = dropToastFor(
      [
        sent("a.png", "a.png", "~/wt/.dux/uploads"),
        sent("b.png", "b.png", "~/wt/.dux/uploads"),
      ],
      agent,
    )
    expect(t.message).toContain("~/wt/.dux/uploads")
    expect(t.message).not.toContain("did not all land together")
  })

  it("sends renamed agent files to the folder they are actually in", () => {
    // The rename note names a folder too, once there are too many renames to
    // list, and it named the wrong one: a user told to look in the worktree
    // root for `a-1.png` will not find it.
    const t = dropToastFor(
      "abcdefg"
        .split("")
        .map((n) => sent(`${n}.png`, `${n}-1.png`, "~/wt/.dux/uploads")),
      agent,
    )
    expect(t.message).toContain("listed in ~/wt/.dux/uploads")
    expect(t.message).not.toContain("worktree root")
  })

  it("does not blame a collision for a name the agent's folder cleaned up", () => {
    // An agent's upload folder saves a slugified name, so a renamed file did
    // not necessarily clash with anything that was already there.
    const t = dropToastFor(
      "ABCDEFG"
        .split("")
        .map((n) =>
          sent(`${n} shot.png`, `${n.toLowerCase()}-shot.png`, "~/wt/.dux/uploads"),
        ),
      agent,
    )
    expect(t.message).toContain(
      "7 were saved under different names, which are listed in ~/wt/.dux/uploads",
    )
    expect(t.message).not.toContain("already existed")
  })

  it("claims only that the path was SENT, never that it was pasted", () => {
    // A write to the PTY socket is not acknowledged, and a take-over landing
    // between the upload's courtesy check and the frame reaching the server
    // makes the server drop it silently. So the toast says what dux did.
    for (const t of [
      dropToastFor([sent("a.png")], terminal),
      dropToastFor([sent("a.png"), sent("b.png")], terminal),
      dropToastFor([sent("a.png", "a-1.png")], terminal),
      dropToastFor(mixed, terminal),
      dropToastFor(
        [
          sent("a.png"),
          { kind: "refused", requestedName: "c.png", reason: "too big" },
        ],
        terminal,
      ),
    ]) {
      expect(t.message).not.toContain("pasted")
      expect(t.message).not.toContain("Pasted")
    }
    expect(dropToastFor([sent("a.png")], terminal).message).toContain(
      "sent its path",
    )
  })
})

describe("stranded files whose reasons differ", () => {
  // The uploads are sequential, so the reasons genuinely differ within one
  // drop: a reconnect strands the first file ("the connection dropped"), and
  // another device taking over strands a later one ("another device took over
  // input"). Each file's own reason is reported, not notSent[0].reason for
  // all of them.
  const dropped = "the connection dropped"
  const takeover = "another device took over input"

  it("names each reason, not just the first", () => {
    const t = dropToastFor(
      [
        notSent("a.png", "a.png", "~/code/app", dropped),
        notSent("b.png", "b.png", "~/code/app", takeover),
      ],
      terminal,
    )
    expect(t.tone).toBe("warning")
    expect(t.message).toContain(dropped)
    expect(t.message).toContain(takeover)
    // And each file is attached to the reason that actually applies to it.
    expect(t.message).toContain(
      "a.png (/home/p/code/app/a.png) because the connection dropped",
    )
    expect(t.message).toContain(
      "b.png (/home/p/code/app/b.png) because another device took over input",
    )
  })

  it("groups files that share a reason instead of repeating it", () => {
    const t = dropToastFor(
      [
        notSent("a.png", "a.png", "~/code/app", dropped),
        notSent("b.png", "b.png", "~/code/app", takeover),
        notSent("c.png", "c.png", "~/code/app", dropped),
      ],
      terminal,
    )
    expect(t.message).toContain(
      "a.png (/home/p/code/app/a.png), c.png (/home/p/code/app/c.png) because the connection dropped",
    )
    expect(t.message.match(/the connection dropped/g)).toHaveLength(1)
  })

  it("still reads plainly when every stranded file has the same reason", () => {
    // The common case must not be dressed up as a list of one.
    const t = dropToastFor(
      [
        notSent("a.png", "a.png", "~/code/app", dropped),
        notSent("b.png", "b.png", "~/code/app", dropped),
      ],
      terminal,
    )
    expect(t.message).toContain(`but the path was not sent: ${dropped}.`)
    expect(t.message).not.toContain("because")
  })

  it("keeps every reason even when one of them has more files than it will name", () => {
    // The overflow must not become the discard this fix exists to remove: a
    // reason with too many files to name still says how many more there are,
    // and still says its reason.
    const many = Array.from({ length: MAX_NAMED_FILES + 2 }, (_, i) =>
      notSent(`f${i}.png`, `f${i}.png`, "~/code/app", dropped),
    )
    const t = dropToastFor(
      [...many, notSent("z.png", "z.png", "~/code/app", takeover)],
      terminal,
    )
    expect(t.message).toContain(dropped)
    expect(t.message).toContain(takeover)
    expect(t.message).toContain("and 2 more")
    expect(t.message).toContain(
      "z.png (/home/p/code/app/z.png) because another device took over input",
    )
  })
})

describe("what a refused upload is reported as", () => {
  const busyBody =
    "The server is already handling as many dropped files as it allows at once. Try the drop again shortly."

  it("keeps dux's busy sentence for at-capacity without adding a second retry clause", () => {
    const reason = dropRefusalReason({
      reason: "at-capacity",
      said: busyBody,
      message: busyBody,
    })
    expect(reason).toBe(busyBody)
  })

  it("falls back to a busy sentence when at-capacity carries no words", () => {
    const reason = dropRefusalReason({
      reason: "at-capacity",
      said: null,
      message: "the server refused the upload (503)",
    })
    expect(String(reason)).toContain("busy")
    expect(String(reason)).toContain("try the drop again")
  })

  it("does not treat another 503 reason or a 500 failure as busy", () => {
    const notSent = "dux is shutting down, so nothing was saved."
    expect(
      dropRefusalReason({
        reason: "not-sent",
        said: notSent,
        message: notSent,
      }),
    ).toBe(notSent)

    const diskFailed = "dux could not save the dropped file: permission denied."
    expect(
      dropRefusalReason({
        reason: "failed",
        said: diskFailed,
        message: diskFailed,
      }),
    ).toBe(diskFailed)
  })

  it("keeps chips in dux's sentence on refused, invalid, too-large, and unknown answers", () => {
    const switchedOff = [
      "File drop is switched off on this server. Set ",
      chip("[server] file_drop_max_bytes"),
      " in ",
      chip("config.toml"),
      " to a size in bytes and restart to turn it back on.",
    ]
    const reason = dropRefusalReason({
      reason: "refused",
      said: switchedOff,
      message:
        "File drop is switched off on this server. Set [server] file_drop_max_bytes in config.toml to a size in bytes and restart to turn it back on.",
    })
    expect(reason).toEqual(switchedOff)

    const t = dropToastFor(
      [{ kind: "refused", requestedName: "shot.png", reason }],
      terminal,
    )
    expect(t.prose).toEqual([
      "Could not save ",
      chip("shot.png"),
      ": File drop is switched off on this server. Set ",
      chip("[server] file_drop_max_bytes"),
      " in ",
      chip("config.toml"),
      " to a size in bytes and restart to turn it back on.",
    ])
  })

  it("names an unreachable server for unanswered network failures", () => {
    expect(
      dropRefusalReason({
        reason: "network",
        said: null,
        message: "could not reach the server",
      }),
    ).toBe("could not reach the server")
    expect(
      dropRefusalReason({
        reason: "network",
        said: null,
        message: "",
      }),
    ).toContain("could not be reached")
  })

  it("falls back to the reply message when the server sent no sentence", () => {
    expect(
      dropRefusalReason({
        reason: null,
        said: null,
        message: "the server refused the upload (502)",
      }),
    ).toBe("the server refused the upload (502)")
  })

  it("reads as a busy refusal all the way through to the toast", () => {
    const t = dropToastFor(
      [
        {
          kind: "refused",
          requestedName: "shot.png",
          reason: dropRefusalReason({
            reason: "at-capacity",
            said: busyBody,
            message: busyBody,
          }),
        },
      ],
      terminal,
    )
    expect(t.tone).toBe("error")
    expect(t.message).toBe(
      "Could not save shot.png: The server is already handling as many dropped " +
        "files as it allows at once. Try the drop again shortly.",
    )
    expect(t.message).not.toContain("..")
  })
})

// Where the path went. A drop on a terminal pane writes it to the PTY, so
// "sent" is the honest word; a paste on a phone puts it in the compose DRAFT
// instead, where nothing has been sent to anything yet and the user still has
// to press Send. Reporting a draft insert as "sent its path" told the user the
// agent had it when it did not.
describe("the toast says where the path actually went", () => {
  const draftAgent = { kind: "agent" as const, delivery: "draft" as const }

  it("says the path joined the message, not that it was sent", () => {
    const t = dropToastFor([sent("shot.png")], draftAgent)
    expect(t.tone).toBe("success")
    expect(t.message).toContain("message")
    expect(t.message).not.toContain("sent")
  })

  it("says it for several files too", () => {
    const t = dropToastFor([sent("a.png"), sent("b.png")], draftAgent)
    expect(t.message).not.toContain("sent")
    expect(t.message).toContain("message")
  })

  it("says a stranded file was not ADDED rather than not sent", () => {
    const t = dropToastFor(
      [
        {
          kind: "saved-not-sent",
          requestedName: "shot.png",
          savedName: "shot.png",
          path: "/home/p/code/app/shot.png",
          folderLabel: "~/code/app",
          reason: "another device took over input",
        },
      ],
      draftAgent,
    )
    expect(t.tone).toBe("warning")
    expect(t.message).toContain("not added")
    expect(t.message).toContain("/home/p/code/app/shot.png")
  })

  it("keeps saying 'sent' when nothing says otherwise", () => {
    // The default is the terminal write, so every existing call site is
    // unchanged by the field's existence.
    expect(dropToastFor([sent("shot.png")], { kind: "agent" }).message).toContain(
      "sent its path",
    )
  })
})

describe("dropToastFor, for a long text paste turned into a file", () => {
  // Silently turning a paste into a file is a surprise, so the report has to
  // say so outright: what happened, why (the size), and what the file is
  // called. It rides the SAME rung ladder as a drop rather than a second
  // reporting path, so a refusal or a stranded file still reads correctly.
  const pastedAgent = { kind: "agent" as const, pastedTextChars: 4213 }

  it("says the text was saved instead of typed, names the size, and names the file", () => {
    const t = dropToastFor(
      [sent("pasted-2026-08-09-141530.txt", "pasted-2026-08-09-141530.txt", "~/wt/.dux/uploads")],
      pastedAgent,
    )
    expect(t.tone).toBe("success")
    expect(t.message).toContain("4213 characters")
    expect(t.message).toContain("saved it as a file")
    expect(t.message).toContain("pasted-2026-08-09-141530.txt")
    expect(t.message).toContain("~/wt/.dux/uploads")
    expect(t.message).toContain("sent its path")
  })

  it("keeps the explanation on a rung that went wrong", () => {
    const t = dropToastFor(
      [
        {
          kind: "saved-not-sent",
          requestedName: "pasted-2026-08-09-141530.txt",
          savedName: "pasted-2026-08-09-141530.txt",
          path: "/wt/.dux/uploads/pasted-2026-08-09-141530.txt",
          folderLabel: "~/wt/.dux/uploads",
          reason: "the connection dropped",
        },
      ],
      pastedAgent,
    )
    expect(t.tone).toBe("warning")
    expect(t.message).toContain("4213 characters")
    expect(t.message).toContain("/wt/.dux/uploads/pasted-2026-08-09-141530.txt")
  })

  it("says nothing extra for an ordinary drop", () => {
    // The field is absent for every drop and for an image paste, so no existing
    // report gains a sentence.
    expect(dropToastFor([sent("shot.png")], agent).message).not.toContain(
      "characters",
    )
  })

  it("says it TRIED to save when the save failed, and never claims it did", () => {
    // The rung-1 case, where the lead-in must not lie. The upload was
    // refused, so nothing was saved; and because the paste was cancelled to
    // make room for the file, the text was not typed either. A lead-in that
    // says "dux saved it as a file" in front of "could not save it" tells the
    // user both halves of a contradiction and neither of them is help.
    const t = dropToastFor(
      [
        {
          kind: "refused",
          requestedName: "pasted-2026-08-09-141530.txt",
          reason: "The server is busy. Try the drop again shortly.",
        },
      ],
      pastedAgent,
    )
    expect(t.tone).toBe("error")
    expect(t.message).toContain("4213 characters")
    expect(t.message).toContain("tried to save")
    expect(t.message).not.toContain("so dux saved it as a file")
    expect(t.message).toContain("Could not save pasted-2026-08-09-141530.txt")
  })

  it("names the recovery on every rung: the clipboard still holds the text", () => {
    // The text is neither typed nor saved on the failing rungs, and it is not
    // in the message on the good one either, so the way to get it back has to
    // be in the toast. dux never writes to the clipboard, so the bytes are
    // still exactly where the user copied them from, and the force-text chord
    // inserts them literally.
    const rungs = [
      dropToastFor([sent("pasted.txt")], pastedAgent),
      dropToastFor([notSent("pasted.txt")], pastedAgent),
      dropToastFor(
        [{ kind: "refused", requestedName: "pasted.txt", reason: "nope" }],
        pastedAgent,
      ),
    ]
    for (const t of rungs) {
      expect(t.message).toContain("still on the clipboard")
      expect(t.message).toContain("Ctrl+Shift+v")
      expect(t.message).toContain("Cmd+Shift+v")
      // The opt-out, named where the user is definitely looking. A toast that
      // explains a surprise without saying how to stop it happening again is
      // half a message.
      expect(t.message).toContain("Save long pastes as a file")
    }
  })

  it("says the path joined the message, not that the text was typed at the agent", () => {
    // On the compose surface the delivery is a draft insert, and the ladder
    // already says "added its path to your message". A lead-in still saying
    // "rather than typing it into the agent" contradicts the sentence directly
    // after it.
    const t = dropToastFor([sent("pasted.txt")], {
      ...pastedAgent,
      delivery: "draft",
    })
    expect(t.message).toContain("added its path to your message")
    expect(t.message).toContain("rather than putting the text in your message")
    expect(t.message).not.toContain("typing it into the agent")
  })

  it("says the text was typed at the agent when the delivery is the terminal", () => {
    const t = dropToastFor([sent("pasted.txt")], pastedAgent)
    expect(t.message).toContain("rather than typing it into the agent")
    expect(t.message).not.toContain("putting the text in your message")
  })
})

describe("which drop reports wait for the user", () => {
  // A sticky report is one the user must act on OUTSIDE the toast to recover
  // from, or one where something may have been lost. Everything else retires on
  // its own clock, because a screen that fills with reports nobody dismissed is
  // the friction this whole policy exists to remove. The bar is high on purpose.

  it("pins a report carrying the path of a file that was saved but never delivered", () => {
    // This is the archetype. The file is on disk, the agent has not been given
    // it, and the full path in this sentence is the only copy of where it went:
    // nothing else on screen names it. Recovering means typing that path or
    // dropping the file again, which is work the user cannot start after the
    // toast has cleared itself away.
    const t = dropToastFor([notSent("shot.png")], agent)
    expect(t.tone).toBe("warning")
    expect(t.sticky).toBe(true)
    expect(t.message).toContain("shot.png")
  })

  it("pins it on the compose surface too, where the path joined a draft that may not survive", () => {
    const t = dropToastFor([notSent("shot.png")], {
      kind: "agent",
      delivery: "draft",
    })
    expect(t.sticky).toBe(true)
  })

  it("pins a long text paste that ended up saved nowhere, because the paste was cancelled to make room for it", () => {
    // dux cancels the paste before saving, so a failed save leaves the text
    // neither typed nor saved. It is still on the clipboard and the report says
    // so, which is exactly the instruction that must not vanish.
    const t = dropToastFor(
      [{ kind: "refused", requestedName: "pasted.txt", reason: "the disk is full" }],
      { kind: "agent", pastedTextChars: 4213 },
    )
    expect(t.tone).toBe("error")
    expect(t.sticky).toBe(true)
  })

  it("does NOT pin a failed FILE drop, because the file is still where the user dragged it from", () => {
    const t = dropToastFor(
      [{ kind: "refused", requestedName: "shot.png", reason: "the disk is full" }],
      agent,
    )
    expect(t.tone).toBe("error")
    expect(t.sticky).toBe(false)
  })

  it("does NOT pin a partial refusal, since what was refused was never taken from the user", () => {
    const t = dropToastFor(
      [
        sent("a.png"),
        { kind: "refused", requestedName: "b.png", reason: "too large" },
      ],
      agent,
    )
    expect(t.tone).toBe("warning")
    expect(t.sticky).toBe(false)
  })

  it("does NOT pin a plain success", () => {
    expect(dropToastFor([sent("shot.png")], agent).sticky).toBe(false)
    expect(dropToastFor([sent("a.png"), sent("b.png")], agent).sticky).toBe(false)
  })
})

describe("pre-send size and switched-off checks", () => {
  it("refuses files over the limit naming the limit and setting chips, and allows exact-limit files", () => {
    expect(preDropRefusal({ size: 1024 }, 1024)).toBeNull()
    expect(preDropRefusal({ size: 9999 }, undefined)).toBeNull()
    const refusal = preDropRefusal({ size: 1025 }, 1024)
    expect(refusal).not.toBeNull()
    expect(proseText(refusal!)).toContain("1 KiB")
    expect(proseText(refusal!)).toContain("[server] file_drop_max_bytes")
    expect(proseText(refusal!)).toContain("config.toml")
    expect(refusal).toContainEqual(chip("[server] file_drop_max_bytes"))
    expect(refusal).toContainEqual(chip("config.toml"))
  })

  it("refuses every file when file drop is switched off and names the setting chips", () => {
    const refusal = preDropRefusal({ size: 1 }, 0)
    expect(refusal).not.toBeNull()
    expect(proseText(refusal!)).toContain("switched off")
    expect(refusal).toContainEqual(chip("[server] file_drop_max_bytes"))
    expect(refusal).toContainEqual(chip("config.toml"))
  })
})

describe("dropped-files notice wording and total file-name cap", () => {
  it("agrees in number for refused files alongside a stranded save", () => {
    const one = dropToastFor(
      [
        notSent("kept.png"),
        { kind: "refused", requestedName: "a.png", reason: "too large" },
      ],
      terminal,
    )
    expect(one.message).toContain("a.png (too large) was not saved at all.")

    const two = dropToastFor(
      [
        notSent("kept.png"),
        { kind: "refused", requestedName: "a.png", reason: "too large" },
        { kind: "refused", requestedName: "b.png", reason: "too large" },
      ],
      terminal,
    )
    expect(two.message).toContain("a.png, b.png (too large) were not saved at all.")
  })

  it("uses singular path wording when 1 of N files is saved", () => {
    const sentToast = dropToastFor(
      [
        sent("ok.png"),
        { kind: "refused", requestedName: "b.png", reason: "too large" },
        { kind: "refused", requestedName: "c.png", reason: "too large" },
        { kind: "refused", requestedName: "d.png", reason: "too large" },
      ],
      terminal,
    )
    expect(sentToast.message).toContain("Saved 1 of 4 files to ~/code/app and sent its path.")

    const draftToast = dropToastFor(
      [
        sent("ok.png"),
        { kind: "refused", requestedName: "b.png", reason: "too large" },
      ],
      { kind: "agent", delivery: "draft" },
    )
    expect(draftToast.message).toContain("Saved 1 of 2 files to ~/code/app and added its path to your message.")

    const pluralToast = dropToastFor(
      [
        sent("a.png"),
        sent("b.png"),
        { kind: "refused", requestedName: "c.png", reason: "too large" },
      ],
      terminal,
    )
    expect(pluralToast.message).toContain("Saved 2 of 3 files to ~/code/app and sent their paths.")
  })

  it("names at most MAX_NAMED_FILES files in total across groups and separates unshown reasons", () => {
    const acrossTwo = refusedReasonList([
      { requestedName: "a.png", reason: "too large" },
      { requestedName: "b.png", reason: "too large" },
      { requestedName: "c.png", reason: "too large" },
      { requestedName: "d.png", reason: "bad name" },
      { requestedName: "e.png", reason: "bad name" },
      { requestedName: "f.png", reason: "bad name" },
      { requestedName: "g.png", reason: "bad name" },
    ])
    const acrossTwoText = proseText(acrossTwo)
    expect(acrossTwoText).toBe("a.png, b.png, c.png (too large); d.png, e.png and 2 more (bad name)")
    expect(acrossTwoText).not.toContain("f.png")

    const sixDistinct = refusedReasonList(
      Array.from({ length: MAX_NAMED_FILES + 2 }, (_, i) => ({
        requestedName: `f${i}.png`,
        reason: `reason ${i}`,
      })),
    )
    const sixDistinctText = proseText(sixDistinct)
    expect(sixDistinctText).toBe(
      "f0.png (reason 0), f1.png (reason 1), f2.png (reason 2), f3.png (reason 3), f4.png (reason 4); and 2 more for other reasons",
    )
    expect(sixDistinctText).not.toContain("f5.png")

    const oneOtherGroup = refusedReasonList([
      { requestedName: "a.png", reason: "r1" },
      { requestedName: "b.png", reason: "r1" },
      { requestedName: "c.png", reason: "r1" },
      { requestedName: "d.png", reason: "r2" },
      { requestedName: "e.png", reason: "r2" },
      { requestedName: "f.png", reason: "r2" },
      { requestedName: "g.png", reason: "r3" },
      { requestedName: "h.png", reason: "r3" },
    ])
    expect(proseText(oneOtherGroup)).toBe(
      "a.png, b.png, c.png (r1); d.png, e.png and 1 more (r2); and 2 more for another reason",
    )
  })
})
