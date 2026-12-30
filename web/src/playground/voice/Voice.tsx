/** Voice: a live conversation over /v1/realtime (see VoiceSession). */

import { cn } from "cn";
import { Loader2 } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { SelectField } from "@/components/SelectField";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { number } from "@/lib/format";
import { usePlayground } from "../context";
import { Controls, initialModel, modelOptions, Panel, TextAreaField, Toggle, VOICES } from "../controls";
import type { TabProps } from "../Playground";
import { addError, addTyped, foldLog, foldTranscript, type Logged, type Transcript } from "./events";
import { type Turns, VoiceSession } from "./VoiceSession";

/** OpenAI's current realtime model name; the list would otherwise start at an older alias. */
const DEFAULT_MODEL = "gpt-realtime";
const NATIVE_VOICES = ["longanqian", "longanlufeng", "longanlingxin", "sherry", "hannah", "daniel"];
const VOICE_OPTIONS: [string, string][] = [
  ...VOICES.map((v): [string, string] => [v, v]),
  ...NATIVE_VOICES.map((v): [string, string] => [v, `${v} (Token Plan voice)`]),
];
const TURNS: [Turns, string][] = [
  ["server_vad", "Automatic: reply after a pause"],
  ["semantic_vad", "Smart turn: reply when you're done"],
  ["manual", "Push to talk"],
];

type Phase = "idle" | "starting" | "live";

const clock = (seconds: number) =>
  `${Math.floor(seconds / 60)}:${String(Math.floor(seconds % 60)).padStart(2, "0")}`;

export default function VoiceTab({ family, wanted }: TabProps) {
  const { client } = usePlayground();
  const [model, setModel] = useState(() => initialModel(family, wanted, DEFAULT_MODEL));
  // Token Plan fixes the voice when the session starts, so it can't change mid-conversation.
  const [voice, setVoice] = useState("marin");
  const [turns, setTurns] = useState<Turns>("server_vad");
  const [search, setSearch] = useState(false);
  const [instructions, setInstructions] = useState(
    "You are a friendly voice assistant. Keep answers short and natural.",
  );
  const [phase, setPhase] = useState<Phase>("idle");
  const [status, setStatus] = useState("Not connected.");
  const [speaking, setSpeaking] = useState(false);
  const [transcript, setTranscript] = useState<Transcript>([]);
  const [log, setLog] = useState<Logged[]>([]);
  const [typed, setTyped] = useState("");
  const session = useRef<VoiceSession | null>(null);
  const meter = useRef<HTMLMeterElement>(null);

  // Leaving the playground (or signing out) ends the conversation and frees the microphone.
  useEffect(() => () => session.current?.stop(), []);

  const view = useMemo(
    () => ({
      status: setStatus,
      event: (direction: "→" | "←", event: { type: string }) => {
        setLog((l) => foldLog(l, direction, event));
        if (direction === "←") setTranscript((t) => foldTranscript(t, event));
      },
      // About 25 times a second: straight to the element, not through state.
      level: (value: number) => {
        if (meter.current) meter.current.value = Math.min(1, value * 6);
      },
      speaking: setSpeaking,
      tick: (seconds: number, tokens: number) => {
        const how = session.current?.manual ? "hold the button to talk" : "just talk";
        setStatus(`Live · ${clock(seconds)} · ${number(tokens)} tokens · ${how}`);
      },
      connected: () => setPhase("live"),
      ended: (problem: string | null) => {
        session.current = null;
        setPhase("idle");
        setSpeaking(false);
        if (meter.current) meter.current.value = 0;
        setStatus(problem ?? "Conversation ended.");
        if (problem) setTranscript((t) => addError(t, `ended-${Date.now()}`, problem));
      },
    }),
    [],
  );

  const start = async () => {
    if (session.current) return;
    setTranscript([]);
    setLog([]);
    setPhase("starting");
    const s = new VoiceSession(
      client,
      { model, voice, turns, search, instructions: instructions.trim() },
      view,
    );
    session.current = s;
    try {
      await s.start();
    } catch (e) {
      s.release();
      const refused = e instanceof DOMException && e.name === "NotAllowedError";
      view.ended(refused ? "Microphone access was refused." : e instanceof Error ? e.message : String(e));
    }
  };

  const say = () => {
    const text = typed.trim();
    if (!text || !session.current) return;
    setTranscript((t) => addTyped(t, `typed-${Date.now()}`, text));
    session.current.say(text);
    setTyped("");
  };

  const hold = (down: boolean) => session.current?.hold(down);
  const busy = phase !== "idle";
  const manual = turns === "manual";

  return (
    <>
      <Panel
        title="Voice conversation"
        cost="Billed by Token Plan per token of audio and text; session time counts under Usage. Use headphones so the reply isn't picked up by the microphone."
      >
        <fieldset
          disabled={busy}
          className="grid min-w-0 grid-cols-[minmax(0,1fr)] gap-4 disabled:opacity-60"
        >
          <Controls>
            <SelectField label="Model" value={model} options={modelOptions(family)} onChange={setModel} />
            <SelectField label="Voice" value={voice} options={VOICE_OPTIONS} onChange={setVoice} />
            <SelectField label="Turns" value={turns} options={TURNS} onChange={(v) => setTurns(v as Turns)} />
          </Controls>
          <Toggle label="Web search" checked={search} onChange={setSearch} disabled={busy} />
          <TextAreaField label="Instructions" value={instructions} onChange={setInstructions} rows={2} />
        </fieldset>
        <div className="flex flex-wrap items-center gap-3">
          {phase !== "live" ? (
            <Button onClick={start} disabled={phase === "starting"} aria-label="Start a voice conversation">
              {phase === "starting" && <Loader2 className="animate-spin" aria-hidden />}
              Start conversation
            </Button>
          ) : (
            manual && (
              <Button
                variant="outline"
                className="touch-none border-primary text-primary select-none active:bg-primary active:text-primary-foreground"
                onPointerDown={() => hold(true)}
                onPointerUp={() => hold(false)}
                onPointerLeave={() => hold(false)}
                onPointerCancel={() => hold(false)}
              >
                Hold to talk
              </Button>
            )
          )}
          <Button variant="outline" disabled={phase !== "live"} onClick={() => session.current?.stop()}>
            End
          </Button>
          <meter ref={meter} aria-label="Microphone level" min={0} max={1} value={0} className="h-2.5 w-32" />
        </div>
        <p role="status" className={cn("text-sm text-muted-foreground", speaking && "text-primary")}>
          {speaking ? `${status} · speaking` : status}
        </p>
      </Panel>

      <section
        aria-label="Conversation"
        className="mb-5 grid grid-cols-[minmax(0,1fr)] gap-3 rounded-xl border bg-card p-4 shadow-sm md:p-5"
      >
        <h2 className="font-semibold">Conversation</h2>
        <div aria-live="polite" className="grid max-h-96 gap-2 overflow-y-auto">
          {transcript.length === 0 && (
            <p className="text-sm text-muted-foreground">Start a conversation and speak, or type below.</p>
          )}
          {transcript.map((line) => (
            <p
              key={line.id}
              data-role={line.role}
              className={cn(line.role === "error" && "text-destructive")}
            >
              <span className="mr-2 font-semibold">
                {line.role === "user" ? "You" : line.role === "assistant" ? "Assistant" : "Error"}
              </span>
              {line.text}
              {line.tentative && <span className="text-muted-foreground">{line.tentative}</span>}
              {line.tags.map((tag) => (
                <span key={tag} className="ml-2 rounded border px-1.5 text-xs text-muted-foreground">
                  {tag}
                </span>
              ))}
            </p>
          ))}
        </div>
        <Input
          aria-label="Type a message"
          placeholder="Press Enter to send"
          disabled={phase !== "live"}
          value={typed}
          onChange={(e) => setTyped(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.nativeEvent.isComposing) say();
          }}
        />
        <details className="rounded-lg border">
          <summary className="cursor-pointer px-3 py-2 text-sm font-medium select-none">Events</summary>
          <ol className="max-h-72 overflow-y-auto border-t px-3 py-2 font-mono text-xs">
            {log.map((e) => (
              <li key={e.id} className={e.direction === "→" ? "text-muted-foreground" : undefined}>
                {e.direction} {e.type}
                {e.count > 1 ? ` ×${e.count}` : ""}
                {e.detail}
              </li>
            ))}
          </ol>
        </details>
      </section>
    </>
  );
}
