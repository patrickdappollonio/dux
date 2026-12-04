import { describe, expect, it } from "vitest"

import { commandFileName, formatArgLine, splitArgLine } from "./providerArgs"

describe("splitArgLine", () => {
  it("returns an empty array for empty or whitespace-only input", () => {
    expect(splitArgLine("")).toEqual({ ok: true, args: [] })
    expect(splitArgLine("   \t  ")).toEqual({ ok: true, args: [] })
  })

  it("splits plain whitespace-separated arguments", () => {
    expect(splitArgLine("--no-auto-commits --dark-mode")).toEqual({
      ok: true,
      args: ["--no-auto-commits", "--dark-mode"],
    })
    expect(splitArgLine("  resume\t--last  ")).toEqual({
      ok: true,
      args: ["resume", "--last"],
    })
  })

  it("understands double-quoted arguments with spaces and escaped characters", () => {
    expect(splitArgLine('--model "my model"')).toEqual({
      ok: true,
      args: ["--model", "my model"],
    })
    expect(splitArgLine('--prompt "say \\"hi\\" to \\\\world"')).toEqual({
      ok: true,
      args: ["--prompt", 'say "hi" to \\world'],
    })
    // POSIX double-quote escapes also unescape \$ and \`.
    expect(splitArgLine('"\\$HOME" "\\`date\\`"')).toEqual({
      ok: true,
      args: ["$HOME", "`date`"],
    })
    // Non-escape backslashes inside double quotes stay literal (e.g. regexes or paths).
    expect(splitArgLine('"foo\\nbar"')).toEqual({
      ok: true,
      args: ["foo\\nbar"],
    })
  })

  it("understands single-quoted arguments with spaces, apostrophes via adjacent quoting, and literal backslashes", () => {
    expect(splitArgLine("--model 'my model'")).toEqual({
      ok: true,
      args: ["--model", "my model"],
    })
    expect(splitArgLine("'it'\\''s here'")).toEqual({
      ok: true,
      args: ["it's here"],
    })
    expect(splitArgLine("'a\\b\"c'")).toEqual({
      ok: true,
      args: ['a\\b"c'],
    })
  })

  it("understands backslash-escaped spaces and quotes outside quotes", () => {
    expect(splitArgLine("--path my\\ folder/it\\'s\\ here")).toEqual({
      ok: true,
      args: ["--path", "my folder/it's here"],
    })
  })

  it("joins adjacent quoted and unquoted segments into a single argument", () => {
    expect(splitArgLine('--model="my model"')).toEqual({
      ok: true,
      args: ["--model=my model"],
    })
    expect(splitArgLine('""')).toEqual({
      ok: true,
      args: [""],
    })
    expect(splitArgLine("''")).toEqual({
      ok: true,
      args: [""],
    })
  })

  it("reports an error for an unclosed double quote, single quote, or trailing backslash", () => {
    expect(splitArgLine('--model "my model')).toEqual({
      ok: false,
      quote: '"',
    })
    expect(splitArgLine("--model 'my model")).toEqual({
      ok: false,
      quote: "'",
    })
    expect(splitArgLine("--model foo\\")).toEqual({
      ok: false,
      quote: "\\",
    })
    // Trailing backslash inside an unclosed double quote still reports the unclosed double quote.
    expect(splitArgLine('"abc\\')).toEqual({
      ok: false,
      quote: '"',
    })
  })
})

describe("formatArgLine", () => {
  it("joins plain arguments with spaces and quotes arguments containing spaces or quotes", () => {
    expect(formatArgLine([])).toBe("")
    expect(formatArgLine(["--continue"])).toBe("--continue")
    expect(formatArgLine(["--model", "my model"])).toBe('--model "my model"')
    expect(formatArgLine(["-c", "exec cat"])).toBe('-c "exec cat"')
    expect(formatArgLine(["it's here"])).toBe('"it\'s here"')
    expect(formatArgLine(['say "hi"'])).toBe('\'say "hi"\'')
    expect(formatArgLine([""])).toBe('""')
  })

  it("round-trips arguments with spaces, apostrophes, double quotes, backslashes, and empty strings", () => {
    const cases: string[][] = [
      [],
      ["--continue"],
      ["--model", "my model"],
      ["-c", "exec cat"],
      ["it's here"],
      ['say "hi"'],
      ["both 'single' and \"double\""],
      ["a\\b", "c\\d e"],
      ["$HOME/my file"],
      ["\\$HOME", "\\`date\\`"],
      ["", "--flag", ""],
    ]
    for (const args of cases) {
      const formatted = formatArgLine(args)
      expect(splitArgLine(formatted), formatted).toEqual({ ok: true, args })
    }
  })
})

describe("commandFileName", () => {
  it("extracts the file name from bare commands and Unix paths", () => {
    expect(commandFileName("claude")).toBe("claude")
    expect(commandFileName("  codex  ")).toBe("codex")
    expect(commandFileName("/usr/local/bin/codex")).toBe("codex")
    expect(commandFileName("/opt/bin/kilocode/")).toBe("kilocode")
    expect(commandFileName("/opt/bin/claude/.")).toBe("claude")
    expect(commandFileName("")).toBeUndefined()
    expect(commandFileName("   ")).toBeUndefined()
    expect(commandFileName("/")).toBeUndefined()
    expect(commandFileName("/usr/local/..")).toBeUndefined()
  })
})
