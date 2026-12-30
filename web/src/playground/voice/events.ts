/**
 * The voice tab's view of a realtime conversation, folded from events: the transcript (lines keyed
 * by item id, so a transcript that arrives late lands in the right place) and the event log (the
 * last events, with chatty ones counted rather than listed).
 */

/** A realtime event as received or sent (only `type` is guaranteed). */
export interface RealtimeEvent {
  type: string;
  [field: string]: unknown;
}

export interface Line {
  id: string;
  role: "user" | "assistant" | "error";
  text: string;
  /** The model's not-yet-final guess at the rest of what the user said. */
  tentative: string;
  tags: string[];
}

export type Transcript = readonly Line[];

function upsert(
  t: Transcript,
  id: string,
  role: Line["role"],
  change: (line: Line) => Partial<Line>,
): Transcript {
  const at = t.findIndex((l) => l.id === id);
  const line = at >= 0 ? (t[at] as Line) : { id, role, text: "", tentative: "", tags: [] };
  const next = { ...line, ...change(line) };
  return at >= 0 ? t.map((l, i) => (i === at ? next : l)) : [...t, next];
}

const str = (v: unknown) => (typeof v === "string" ? v : "");

export function addTyped(t: Transcript, id: string, text: string): Transcript {
  return upsert(t, id, "user", () => ({ text }));
}

export function addError(t: Transcript, id: string, message: string): Transcript {
  return upsert(t, id, "error", () => ({ text: message }));
}

/** The transcript after a server event. */
export function foldTranscript(t: Transcript, e: RealtimeEvent): Transcript {
  const item = str(e.item_id);
  switch (e.type) {
    case "input_audio_buffer.speech_started":
      return upsert(t, item, "user", () => ({ text: "", tentative: "…" }));
    case "input_audio_buffer.committed":
      return upsert(t, item, "user", () => ({}));
    case "conversation.item.input_audio_transcription.delta":
      return upsert(t, item, "user", (l) => ({ text: l.text + str(e.delta), tentative: str(e.stash) }));
    case "conversation.item.input_audio_transcription.completed":
      return upsert(t, item, "user", () => ({
        text: str(e.transcript).trim() || "(nothing heard)",
        tentative: "",
      }));
    case "response.output_audio_transcript.delta":
    case "response.output_text.delta":
      return upsert(t, item, "assistant", (l) => ({ text: l.text + str(e.delta) }));
    case "response.done": {
      const response = e.response as { status?: string; output?: { id?: string }[] } | undefined;
      const id = response?.output?.[0]?.id;
      if (response?.status !== "cancelled" || !id || !t.some((l) => l.id === id)) return t;
      return upsert(t, id, "assistant", (l) => ({ tags: [...l.tags, "interrupted"] }));
    }
    case "error": {
      const error = e.error as { message?: string } | undefined;
      return addError(t, `error-${str(e.event_id) || t.length}`, error?.message ?? "Unknown error");
    }
    default:
      return t;
  }
}

export type Direction = "→" | "←";

export interface Logged {
  id: number;
  direction: Direction;
  type: string;
  count: number;
  detail: string;
}

/** Sent and received many times a second; one counted line each instead of hundreds. */
const CHATTY = new Set([
  "input_audio_buffer.append",
  "response.output_audio.delta",
  "response.output_audio_transcript.delta",
  "response.output_text.delta",
  "conversation.item.input_audio_transcription.delta",
]);

export const LOG_LIMIT = 120;
let logIds = 0;

/** The log (newest first) after an event in either direction. */
export function foldLog(log: readonly Logged[], direction: Direction, e: RealtimeEvent): Logged[] {
  const type = e.type || "(no type)";
  const newest = log[0];
  if (CHATTY.has(type) && newest?.type === type && newest.direction === direction) {
    return [{ ...newest, count: newest.count + 1 }, ...log.slice(1)];
  }
  const error = e.error as { message?: string } | undefined;
  const entry = {
    id: ++logIds,
    direction,
    type,
    count: 1,
    detail: type === "error" ? `: ${error?.message}` : "",
  };
  return [entry, ...log.slice(0, LOG_LIMIT - 1)];
}
