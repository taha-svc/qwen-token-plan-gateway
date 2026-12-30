/**
 * One live voice conversation, held the way a browser app would: a one-use client secret minted
 * through the playground (so the session counts as "admin-playground"), then the SDK's realtime
 * socket to /v1/realtime. The microphone is captured by an AudioWorklet at the device's rate (the
 * gateway resamples it), and replies are scheduled back to back on the same AudioContext.
 */
import type OpenAI from "openai";
import type { OpenAIRealtimeWebSocket } from "openai/realtime/websocket";
import { openRealtime } from "@/lib/openai";
import type { Direction, RealtimeEvent } from "./events";
import workletUrl from "./worklet.ts?worker&url";

/** Sample rates the gateway accepts for audio/pcm input. */
const PCM_RATES = [8000, 16000, 24000, 44100, 48000];
/** Token Plan replies at 24 kHz. */
const OUTPUT_RATE = 24000;
/** Microphone audio kept while the socket opens, so the first words aren't lost (5 s of 40 ms chunks). */
const MAX_EARLY_CHUNKS = 125;

export type Turns = "server_vad" | "semantic_vad" | "manual";

export interface VoiceSettings {
  model: string;
  voice: string;
  turns: Turns;
  search: boolean;
  instructions: string;
}

/** What the session tells the view. */
export interface VoiceView {
  status: (text: string) => void;
  event: (direction: Direction, event: RealtimeEvent) => void;
  /** The microphone's level, 0–1, about 25 times a second. */
  level: (value: number) => void;
  speaking: (on: boolean) => void;
  tick: (seconds: number, tokens: number) => void;
  connected: () => void;
  /** The conversation is over; `problem` says why if it wasn't the user's doing. */
  ended: (problem: string | null) => void;
}

function base64(buffer: ArrayBuffer): string {
  const bytes = new Uint8Array(buffer);
  let text = "";
  for (let i = 0; i < bytes.length; i += 0x8000)
    text += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(text);
}

function pcmFloats(b64: string): Float32Array<ArrayBuffer> {
  const bytes = Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
  const pcm = new Int16Array(bytes.buffer, 0, bytes.length >> 1);
  return Float32Array.from(pcm, (s) => s / 0x8000);
}

const REFUSED =
  "The gateway refused the session: the key's session limit or daily realtime minutes may be used up, or Token Plan is unavailable.";

export class VoiceSession {
  readonly manual: boolean;
  private socket: OpenAIRealtimeWebSocket | null = null;
  private stream: MediaStream | null = null;
  private audio: AudioContext | null = null;
  private capture: AudioWorkletNode | null = null;
  private readonly early: string[] = [];
  private readonly playing = new Set<AudioBufferSourceNode>();
  private playhead = 0;
  private talking = false;
  private tokens = 0;
  private started = 0;
  private timer: ReturnType<typeof setInterval> | null = null;
  private done = false;

  constructor(
    private readonly client: OpenAI,
    private readonly settings: VoiceSettings,
    private readonly view: VoiceView,
  ) {
    this.manual = settings.turns === "manual";
  }

  async start(): Promise<void> {
    this.view.status("Asking for the microphone…");
    this.stream = await navigator.mediaDevices.getUserMedia({
      audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true },
    });
    if (this.done) return this.release();
    let audio = new AudioContext();
    if (!PCM_RATES.includes(audio.sampleRate)) {
      await audio.close();
      audio = new AudioContext({ sampleRate: 48000 });
    }
    this.audio = audio;
    await audio.audioWorklet.addModule(workletUrl);
    // Capture starts now; chunks wait in `early` until the socket is open.
    const mic = audio.createMediaStreamSource(this.stream);
    this.capture = new AudioWorkletNode(audio, "mic-capture");
    this.capture.port.onmessage = ({ data }) => this.captured(data);
    mic.connect(this.capture);
    // The worklet writes no output; connecting it keeps it in the rendered graph.
    this.capture.connect(audio.destination);

    this.view.status("Starting a session…");
    const { model, voice, turns, search, instructions } = this.settings;
    const session = {
      type: "realtime" as const,
      model,
      instructions,
      audio: {
        input: {
          format: { type: "audio/pcm" as const, rate: audio.sampleRate },
          turn_detection: this.manual ? null : { type: turns },
        },
        output: { voice },
      },
      ...(search ? { enable_search: true } : {}),
    };
    const socket = await openRealtime(this.client, session as Parameters<typeof openRealtime>[1]);
    if (this.done) {
      socket.close();
      return;
    }
    this.socket = socket;
    socket.on("event", (e) => this.receive(e as unknown as RealtimeEvent));
    // Server error events also arrive as "event" (and show in the transcript); this catches the
    // transport's own failures.
    socket.on("error", (err) => {
      if (!err.error) this.view.event("←", { type: "error", error: { message: err.message } });
    });
    await new Promise<void>((resolve, reject) => {
      socket.socket.addEventListener("open", () => resolve(), { once: true });
      socket.socket.addEventListener("close", () => reject(new Error(REFUSED)), { once: true });
    });
    socket.socket.addEventListener("close", (e: CloseEvent) => this.closed(e));

    for (const chunk of this.early.splice(0)) this.send({ type: "input_audio_buffer.append", audio: chunk });
    this.started = performance.now();
    this.timer = setInterval(() => this.view.tick(this.elapsed(), this.tokens), 1000);
    this.view.connected();
    this.view.tick(0, 0);
  }

  private elapsed(): number {
    return (performance.now() - this.started) / 1000;
  }

  private send(event: RealtimeEvent): void {
    if (this.socket?.socket.readyState !== WebSocket.OPEN) return;
    this.socket.send(event as unknown as Parameters<OpenAIRealtimeWebSocket["send"]>[0]);
    this.view.event("→", event);
  }

  private captured({ pcm, level }: { pcm: ArrayBuffer; level: number }): void {
    const muted = this.manual && !this.talking;
    this.view.level(muted ? 0 : level);
    if (muted) return;
    const chunk = base64(pcm);
    if (this.socket?.socket.readyState === WebSocket.OPEN) {
      this.send({ type: "input_audio_buffer.append", audio: chunk });
    } else if (this.early.length < MAX_EARLY_CHUNKS) {
      this.early.push(chunk);
    }
  }

  /** Push to talk: audio flows while held; letting go asks for a reply. */
  hold(down: boolean): void {
    if (!this.manual || this.talking === down) return;
    this.talking = down;
    if (!down) {
      this.send({ type: "input_audio_buffer.commit" });
      this.send({ type: "response.create" });
    }
  }

  say(text: string): void {
    this.send({
      type: "conversation.item.create",
      item: { type: "message", role: "user", content: [{ type: "input_text", text }] },
    });
    this.send({ type: "response.create" });
  }

  private play(b64: string): void {
    const audio = this.audio;
    const samples = pcmFloats(b64);
    if (!audio || !samples.length) return;
    const buffer = audio.createBuffer(1, samples.length, OUTPUT_RATE);
    buffer.copyToChannel(samples, 0);
    const source = audio.createBufferSource();
    source.buffer = buffer;
    source.connect(audio.destination);
    const at = Math.max(audio.currentTime + 0.05, this.playhead);
    source.start(at);
    this.playhead = at + buffer.duration;
    this.playing.add(source);
    source.onended = () => {
      this.playing.delete(source);
      if (!this.playing.size) this.view.speaking(false);
    };
    this.view.speaking(true);
  }

  /** The user started talking over the reply: stop it at once. */
  private interrupt(): void {
    for (const s of this.playing) s.stop();
    this.playing.clear();
    this.playhead = 0;
    this.view.speaking(false);
  }

  private receive(event: RealtimeEvent): void {
    this.view.event("←", event);
    if (event.type === "input_audio_buffer.speech_started") this.interrupt();
    if (event.type === "response.output_audio.delta" && typeof event.delta === "string")
      this.play(event.delta);
    if (event.type === "response.done") {
      const usage = (event.response as { usage?: { total_tokens?: number } } | undefined)?.usage;
      this.tokens += usage?.total_tokens ?? 0;
      this.view.tick(this.elapsed(), this.tokens);
    }
  }

  /** The server or network ended it (a deliberate stop has already cleaned up). */
  private closed(event: CloseEvent): void {
    if (this.done) return;
    this.release();
    const clean = event.code === 1000 || event.code === 1005;
    this.view.ended(
      clean ? null : `The connection closed (${event.code}${event.reason ? `: ${event.reason}` : ""}).`,
    );
  }

  /** The user ended it, or the page went away. */
  stop(): void {
    if (this.done) return;
    const socket = this.socket;
    if (socket && socket.socket.readyState <= WebSocket.OPEN) socket.close({ code: 1000, reason: "OK" });
    this.release();
    this.view.ended(null);
  }

  /** Frees the microphone, speaker and timer; safe to call more than once. */
  release(): void {
    this.done = true;
    if (this.timer) clearInterval(this.timer);
    this.timer = null;
    this.interrupt();
    for (const track of this.stream?.getTracks() ?? []) track.stop();
    this.capture?.port.close();
    if (this.audio && this.audio.state !== "closed") void this.audio.close();
    this.stream = null;
    this.capture = null;
    this.audio = null;
  }
}
