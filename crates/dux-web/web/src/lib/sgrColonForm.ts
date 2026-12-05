// Workaround for @xterm/xterm reading colon-form SGR `38:2:R:G:B` as colour-space + R:G;
// inserts the empty slot (`::`). Drop once sgrColonForm.xterm.test.ts turns red on upgrade.

const ESC = 0x1b
const CSI_BRACKET = 0x5b // [
const SGR_FINAL = 0x6d // m
const COLON = 0x3a
const SEMICOLON = 0x3b

// ASCII '0'-'?' (digits, ':', ';', and private markers '<=>?').
const isParamByte = (b: number) => b >= 0x30 && b <= 0x3f
const isFinalByte = (b: number) => b >= 0x40 && b <= 0x7e

// Cap on buffered CSI bytes so an unterminated sequence cannot stall output.
const MAX_CARRY = 512

export type SgrColonNormalizer = {
  /**
   * Normalise `bytes`, carrying any incomplete CSI to the next call.
   * May return `bytes` itself when unchanged; callers must not mutate the result.
   */
  push: (bytes: Uint8Array) => Uint8Array
  /** Discard any carried partial sequence (call when switching byte streams). */
  reset: () => void
}

export function createSgrColonNormalizer(): SgrColonNormalizer {
  // Extra two bytes allow writing the final or overflow byte before flushing.
  const carry = new Uint8Array(MAX_CARRY + 2)
  let carryLen = 0

  return {
    reset() {
      carryLen = 0
    },
    push(bytes) {
      if (carryLen === 0 && bytes.indexOf(ESC) === -1) return bytes

      let out = new Uint8Array(bytes.length + carryLen + 64)
      let n = 0

      const ensure = (extra: number) => {
        if (n + extra <= out.length) return
        let cap = out.length * 2
        while (cap < n + extra) cap *= 2
        const bigger = new Uint8Array(cap)
        bigger.set(out.subarray(0, n), 0)
        out = bigger
      }
      const emit = (b: number) => {
        ensure(1)
        out[n++] = b
      }
      const releaseCarry = () => {
        ensure(carryLen)
        out.set(carry.subarray(0, carryLen), n)
        n += carryLen
        carryLen = 0
      }

      let i = 0
      while (i < bytes.length) {
        if (carryLen === 0) {
          const next = bytes.indexOf(ESC, i)
          const end = next === -1 ? bytes.length : next
          if (end > i) {
            ensure(end - i)
            out.set(bytes.subarray(i, end), n)
            n += end - i
            i = end
            continue
          }
          carry[carryLen++] = ESC
          i++
          continue
        }

        const b = bytes[i++]

        if (carryLen === 1) {
          if (b === CSI_BRACKET) {
            carry[carryLen++] = b
          } else if (b === ESC) {
            emit(ESC)
          } else {
            emit(ESC)
            emit(b)
            carryLen = 0
          }
          continue
        }

        if (isFinalByte(b)) {
          carry[carryLen++] = b
          const rewritten = rewriteSequence(carry, carryLen)
          if (rewritten === null) {
            releaseCarry()
          } else {
            ensure(rewritten.length)
            out.set(rewritten, n)
            n += rewritten.length
            carryLen = 0
          }
          continue
        }

        if (isParamByte(b)) {
          carry[carryLen++] = b
          if (carryLen > MAX_CARRY) releaseCarry()
          continue
        }

        // Not a param or final byte (e.g. intermediate byte or control): not a plain SGR.
        releaseCarry()
        if (b === ESC) carry[carryLen++] = ESC
        else emit(b)
      }

      return out.subarray(0, n)
    },
  }
}

function rewriteSequence(seq: Uint8Array, len: number): Uint8Array | null {
  if (seq[len - 1] !== SGR_FINAL) return null

  // Accept only digits, `;`, and `:` (rejecting private markers `<=>?`).
  let sawColon = false
  for (let i = 2; i < len - 1; i++) {
    const b = seq[i]
    if (b >= 0x30 && b <= 0x39) continue
    if (b === 0x3b) continue
    if (b === 0x3a) {
      sawColon = true
      continue
    }
    return null
  }
  if (!sawColon) return null

  // Two passes: avoids allocating when no parameter needs rewriting and sizes output exactly.
  const from = 2
  const to = len - 1
  let needed = 0
  let start = from
  for (let i = from; i <= to; i++) {
    if (i === to || seq[i] === SEMICOLON) {
      if (needsColourSpaceSlot(seq, start, i)) needed++
      start = i + 1
    }
  }
  if (needed === 0) return null

  const bytes = new Uint8Array(len + needed)
  bytes[0] = ESC
  bytes[1] = CSI_BRACKET
  let n = 2
  start = from
  for (let i = from; i <= to; i++) {
    if (i !== to && seq[i] !== SEMICOLON) continue
    if (needsColourSpaceSlot(seq, start, i)) {
      // Insert an empty colour-space slot after `38:2` / `48:2` / `58:2` (4 bytes).
      const afterKind = start + 4
      bytes.set(seq.subarray(start, afterKind), n)
      n += 4
      bytes[n++] = COLON
      bytes.set(seq.subarray(afterKind, i), n)
      n += i - afterKind
    } else {
      bytes.set(seq.subarray(start, i), n)
      n += i - start
    }
    if (i !== to) bytes[n++] = SEMICOLON
    start = i + 1
  }
  bytes[n] = SGR_FINAL
  return bytes
}

// Caller guarantees `seq[start..end)` contains only ASCII digits and `:`.
function needsColourSpaceSlot(
  seq: Uint8Array,
  start: number,
  end: number,
): boolean {
  // `38:2:R:G:B` at its very shortest is `38:2:0:0:0`, ten bytes.
  if (end - start < 10) return false
  // The kind: `38`, `48` or `58`, then a colon, then `2`, then a colon.
  const kind = seq[start]
  if (kind !== 0x33 && kind !== 0x34 && kind !== 0x35) return false
  if (seq[start + 1] !== 0x38) return false
  if (seq[start + 2] !== COLON) return false
  if (seq[start + 3] !== 0x32) return false
  if (seq[start + 4] !== COLON) return false

  let colons = 0
  let previous = start + 4
  for (let i = start + 5; i < end; i++) {
    if (seq[i] !== COLON) continue
    if (i === previous + 1) return false
    colons++
    if (colons > 2) return false
    previous = i
  }
  if (colons !== 2) return false
  return previous !== end - 1
}
