/**
 * Splits streamed content into thinking and answer for models that put their reasoning inline as
 * a leading <think>…</think> block (Token Plan's own models use separate reasoning fields).
 *
 * Returns a function that takes a content delta and returns the new thinking and answer text it
 * produced. A possible tag is held back until it's complete, so "<thi" never flashes as answer.
 */
export function thinkSplitter(): (delta: string) => { thinking: string; answer: string } {
  const OPEN = "<think>";
  const CLOSE = "</think>";
  let raw = "";
  let sentThinking = 0;
  let sentAnswer = 0;
  return (delta) => {
    raw += delta;
    let thinking = "";
    let answer = raw;
    const lead = raw.trimStart();
    if (lead.length < OPEN.length && OPEN.startsWith(lead)) {
      answer = ""; // could still become a <think> tag: hold it back
    } else if (lead.startsWith(OPEN)) {
      const body = lead.slice(OPEN.length);
      const end = body.indexOf(CLOSE);
      thinking = end < 0 ? body : body.slice(0, end);
      answer = end < 0 ? "" : body.slice(end + CLOSE.length).trimStart();
      if (end < 0) thinking = withoutPartialTag(thinking, CLOSE);
    }
    const out = { thinking: thinking.slice(sentThinking), answer: answer.slice(sentAnswer) };
    sentThinking = Math.max(sentThinking, thinking.length);
    sentAnswer = Math.max(sentAnswer, answer.length);
    return out;
  };
}

/** Drops a trailing prefix of `tag` ("</th"), which may be the start of the closing tag. */
function withoutPartialTag(text: string, tag: string): string {
  for (let n = tag.length - 1; n > 0; n--) if (text.endsWith(tag.slice(0, n))) return text.slice(0, -n);
  return text;
}
