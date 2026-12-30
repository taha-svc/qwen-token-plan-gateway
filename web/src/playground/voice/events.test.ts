import { describe, expect, it } from "vitest";
import {
  addTyped,
  foldLog,
  foldTranscript,
  LOG_LIMIT,
  type Logged,
  type RealtimeEvent,
  type Transcript,
} from "./events";

const fold = (events: RealtimeEvent[], start: Transcript = []) => events.reduce(foldTranscript, start);

describe("foldTranscript", () => {
  it("shows a spoken turn as it's heard, then its final transcript", () => {
    const t = fold([
      { type: "input_audio_buffer.speech_started", item_id: "u1" },
      { type: "input_audio_buffer.committed", item_id: "u1" },
      {
        type: "conversation.item.input_audio_transcription.delta",
        item_id: "u1",
        delta: "What is",
        stash: " the wea",
      },
    ]);
    expect(t).toEqual([{ id: "u1", role: "user", text: "What is", tentative: " the wea", tags: [] }]);
    const done = fold(
      [
        {
          type: "conversation.item.input_audio_transcription.completed",
          item_id: "u1",
          transcript: " What is the weather? ",
        },
      ],
      t,
    );
    expect(done[0]).toMatchObject({ text: "What is the weather?", tentative: "" });
  });

  it("says when nothing was heard", () => {
    const t = fold([
      { type: "conversation.item.input_audio_transcription.completed", item_id: "u1", transcript: "  " },
    ]);
    expect(t[0]?.text).toBe("(nothing heard)");
  });

  it("keeps a late user transcript above the reply that started first", () => {
    const t = fold([
      { type: "input_audio_buffer.speech_started", item_id: "u1" },
      { type: "response.output_audio_transcript.delta", item_id: "a1", delta: "Sunny" },
      { type: "response.output_text.delta", item_id: "a1", delta: ", 18°C." },
      {
        type: "conversation.item.input_audio_transcription.completed",
        item_id: "u1",
        transcript: "Weather?",
      },
    ]);
    expect(t.map((l) => [l.role, l.text])).toEqual([
      ["user", "Weather?"],
      ["assistant", "Sunny, 18°C."],
    ]);
  });

  it("marks a reply the user talked over as interrupted", () => {
    const t = fold([
      { type: "response.output_audio_transcript.delta", item_id: "a1", delta: "Well" },
      { type: "response.done", response: { status: "cancelled", output: [{ id: "a1" }] } },
      { type: "response.done", response: { status: "completed", output: [{ id: "a1" }] } },
      { type: "response.done", response: { status: "cancelled", output: [{ id: "unknown" }] } },
    ]);
    expect(t).toEqual([{ id: "a1", role: "assistant", text: "Well", tentative: "", tags: ["interrupted"] }]);
  });

  it("adds errors and typed messages as their own lines", () => {
    const t = fold(
      [{ type: "error", event_id: "e1", error: { message: "Unsupported voice" } }],
      addTyped([], "typed-1", "hi"),
    );
    expect(t.map((l) => [l.role, l.text])).toEqual([
      ["user", "hi"],
      ["error", "Unsupported voice"],
    ]);
  });
});

describe("foldLog", () => {
  const log = (entries: [Logged["direction"], string][]) =>
    entries.reduce<Logged[]>((l, [d, type]) => foldLog(l, d, { type }), []);

  it("counts runs of chatty events and lists the rest, newest first", () => {
    const l = log([
      ["→", "session.update"],
      ["→", "input_audio_buffer.append"],
      ["→", "input_audio_buffer.append"],
      ["←", "response.output_audio.delta"],
      ["→", "input_audio_buffer.append"],
      ["←", "session.updated"],
      ["←", "session.updated"],
    ]);
    expect(l.map((e) => `${e.direction} ${e.type} ×${e.count}`)).toEqual([
      "← session.updated ×1",
      "← session.updated ×1",
      "→ input_audio_buffer.append ×1",
      "← response.output_audio.delta ×1",
      "→ input_audio_buffer.append ×2",
      "→ session.update ×1",
    ]);
  });

  it("keeps the last events only, and shows error messages", () => {
    let l: Logged[] = [];
    for (let i = 0; i < LOG_LIMIT + 10; i++) l = foldLog(l, "←", { type: `t${i}` });
    expect(l).toHaveLength(LOG_LIMIT);
    expect(l[0]?.type).toBe(`t${LOG_LIMIT + 9}`);
    expect(foldLog([], "←", { type: "error", error: { message: "boom" } })[0]?.detail).toBe(": boom");
  });
});
