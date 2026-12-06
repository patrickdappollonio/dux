import type { Prose } from "@/lib/prose"
import { proseText } from "@/lib/prose"

/** A reply that did not succeed, in the form dux answers it: the reason and
 * the other headers, and the envelope with the sentence and its names. */
export function duxAnswer(
  status: number,
  headers: Record<string, string>,
  sentence: Prose,
): Response {
  return new Response(
    JSON.stringify({
      error: headers["x-dux-reason"],
      message: proseText(sentence),
      segments: sentence,
    }),
    { status, headers: { "content-type": "application/json", ...headers } },
  )
}

/** dux's answer that the thing a request names is not there. */
export function goneAnswer(subject: string, sentence: Prose = [`That ${subject} is not there.`]) {
  return duxAnswer(404, { "x-dux-reason": "unknown", "x-dux-subject": subject }, sentence)
}
