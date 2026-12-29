// Playground voice tab: a live conversation over /v1/realtime, like a browser app would hold it.
// The page mints a one-use client secret through the playground (so the session is billed to
// "admin-playground"), then connects the WebSocket itself with the secret as a subprotocol.
// The microphone is captured by an AudioWorklet at the device's rate (the gateway resamples
// it) and replies are scheduled back to back on the same AudioContext.

import { input, modelSelect, panel, runButton, select, textarea, toggle, VOICES } from "./controls.js";
import { fmt, h, onLeave, v1 } from "./lib.js";

const WORKLET = "/admin/realtime-worklet.js";
/** Sample rates the gateway accepts for audio/pcm input. */
const PCM_RATES = [8000, 16000, 24000, 44100, 48000];
/** Token Plan replies at 24 kHz. */
const OUTPUT_RATE = 24000;
/** OpenAI's current realtime model name; the list would otherwise start at an older alias. */
const DEFAULT_MODEL = "gpt-realtime";
const NATIVE_VOICES = ["longanqian", "longanlufeng", "longanlingxin", "sherry", "hannah", "daniel"];
const TURNS = [
  ["server_vad", "Automatic: reply after a pause"],
  ["semantic_vad", "Smart turn: reply when you're done"],
  ["manual", "Push to talk"],
];
/** Event types summarised as a running count rather than one line each. */
const CHATTY = new Set([
  "input_audio_buffer.append", "response.output_audio.delta", "response.output_audio_transcript.delta",
  "response.output_text.delta", "conversation.item.input_audio_transcription.delta",
]);

function base64(buffer) {
  const bytes = new Uint8Array(buffer);
  let text = "";
  for (let i = 0; i < bytes.length; i += 0x8000) text += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(text);
}

function pcmFloats(b64) {
  const bytes = Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
  const pcm = new Int16Array(bytes.buffer, 0, bytes.length >> 1);
  return Float32Array.from(pcm, (s) => s / 0x8000);
}

/** Microphone audio kept while the socket opens, so the first words aren't lost (5 s of 40 ms chunks). */
const MAX_EARLY_CHUNKS = 125;

const clock = (seconds) => `${Math.floor(seconds / 60)}:${String(Math.floor(seconds % 60)).padStart(2, "0")}`;

/** The conversation as lines, keyed by item id so late transcripts land in the right place. */
function transcriptView() {
  const el = h("div", { class: "transcript", "aria-live": "polite" });
  const empty = h("p", { class: "muted", text: "Start a conversation and speak, or type below." });
  el.append(empty);
  const lines = new Map();
  const line = (id, role) => {
    let entry = lines.get(id);
    if (!entry) {
      empty.remove();
      const text = h("span", { class: "said" });
      const tentative = h("span", { class: "stash" });
      const node = h("div", { class: `line ${role}` }, h("span", { class: "who", text: role === "user" ? "You" : role === "assistant" ? "Assistant" : "Error" }), text, tentative);
      entry = { node, text, tentative, final: false };
      lines.set(id, entry);
      el.append(node);
      el.scrollTop = el.scrollHeight;
    }
    return entry;
  };
  return {
    el,
    line,
    append(id, role, delta) {
      const l = line(id, role);
      l.text.textContent += delta;
      el.scrollTop = el.scrollHeight;
    },
    set(id, role, text, tentative = "") {
      const l = line(id, role);
      l.text.textContent = text;
      l.tentative.textContent = tentative;
    },
    note(id, text) {
      const l = lines.get(id);
      if (l) l.node.append(h("span", { class: "tag", text }));
    },
    error(message) {
      const l = line(`error-${performance.now()}`, "error");
      l.text.textContent = message;
    },
    clear() {
      lines.clear();
      el.replaceChildren(empty);
    },
  };
}

/** The last events, chatty ones folded into counters, for the Events panel. */
function eventLog() {
  const list = h("ol", { class: "events", reversed: true });
  let last = null;
  return {
    el: h("sl-details", { summary: "Events" }, list),
    add(direction, event) {
      const type = event.type || "(no type)";
      if (CHATTY.has(type) && last?.type === type && last.direction === direction) {
        last.count += 1;
        last.node.textContent = `${direction} ${type} ×${last.count}`;
        return;
      }
      const detail = type === "error" ? `: ${event.error?.message}` : "";
      const node = h("li", { class: direction === "→" ? "out" : "in", text: `${direction} ${type}${detail}` });
      list.prepend(node);
      while (list.children.length > 120) list.lastChild.remove();
      last = { type, direction, count: 1, node };
    },
    clear() { list.replaceChildren(); last = null; },
  };
}

/** One live conversation: microphone, socket and speaker. */
class VoiceSession {
  constructor(ui) {
    this.ui = ui;
    this.playhead = 0;
    this.playing = new Set();
    this.talking = false;
    this.tokens = 0;
    this.early = [];
  }

  async start({ model, voice, turns, search, instructions }) {
    this.manual = turns === "manual";
    this.ui.status("Asking for the microphone…");
    this.stream = await navigator.mediaDevices.getUserMedia({
      audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true },
    });
    this.audio = new AudioContext();
    if (!PCM_RATES.includes(this.audio.sampleRate)) {
      await this.audio.close();
      this.audio = new AudioContext({ sampleRate: 48000 });
    }
    await this.audio.audioWorklet.addModule(WORKLET);
    // Capture starts now; chunks wait in `early` until the socket is open.
    const mic = this.audio.createMediaStreamSource(this.stream);
    this.capture = new AudioWorkletNode(this.audio, "mic-capture");
    this.capture.port.onmessage = ({ data }) => this.captured(data);
    mic.connect(this.capture);
    // The worklet writes no output; connecting it keeps it in the rendered graph.
    this.capture.connect(this.audio.destination);

    this.ui.status("Starting a session…");
    const session = {
      type: "realtime",
      instructions,
      audio: {
        input: {
          format: { type: "audio/pcm", rate: this.audio.sampleRate },
          turn_detection: this.manual ? null : { type: turns },
        },
        output: { voice },
      },
    };
    if (search) session.enable_search = true;
    const secret = await (await v1("realtime/client_secrets", { json: { session: { ...session, model } } })).json();

    const url = `${location.origin.replace(/^http/, "ws")}/v1/realtime?model=${encodeURIComponent(model)}`;
    this.ws = new WebSocket(url, ["realtime", `openai-insecure-api-key.${secret.value}`]);
    this.ws.addEventListener("message", (e) => this.receive(JSON.parse(e.data)));
    this.ws.addEventListener("close", (e) => this.closed(e));
    await new Promise((resolve, reject) => {
      this.ws.addEventListener("open", resolve, { once: true });
      this.ws.addEventListener("error", () => reject(new Error(
        "The gateway refused the session: the key's session limit or daily realtime minutes may be used up, or Token Plan is unavailable.",
      )), { once: true });
    });

    for (const audio of this.early.splice(0)) this.send({ type: "input_audio_buffer.append", audio });
    this.started = performance.now();
    this.timer = setInterval(() => this.ui.clock(this.elapsed(), this.tokens), 1000);
    this.ui.connected(this.manual);
  }

  elapsed() {
    return (performance.now() - this.started) / 1000;
  }

  send(event) {
    if (this.ws?.readyState !== WebSocket.OPEN) return;
    this.ws.send(JSON.stringify(event));
    this.ui.log("→", event);
  }

  captured({ pcm, level }) {
    this.ui.level(this.manual && !this.talking ? 0 : level);
    if (this.manual && !this.talking) return;
    const audio = base64(pcm);
    if (this.ws?.readyState === WebSocket.OPEN) {
      this.send({ type: "input_audio_buffer.append", audio });
    } else if (this.early.length < MAX_EARLY_CHUNKS) {
      this.early.push(audio);
    }
  }

  /** Push to talk: audio flows while held; letting go asks for a reply. */
  hold(down) {
    if (!this.manual || this.talking === down) return;
    this.talking = down;
    if (!down) {
      this.send({ type: "input_audio_buffer.commit" });
      this.send({ type: "response.create" });
    }
  }

  say(text) {
    const id = `typed-${performance.now()}`;
    this.ui.transcript.set(id, "user", text);
    this.send({ type: "conversation.item.create", item: { type: "message", role: "user", content: [{ type: "input_text", text }] } });
    this.send({ type: "response.create" });
  }

  play(b64) {
    const samples = pcmFloats(b64);
    if (!samples.length) return;
    const buffer = this.audio.createBuffer(1, samples.length, OUTPUT_RATE);
    buffer.copyToChannel(samples, 0);
    const source = this.audio.createBufferSource();
    source.buffer = buffer;
    source.connect(this.audio.destination);
    const at = Math.max(this.audio.currentTime + 0.05, this.playhead);
    source.start(at);
    this.playhead = at + buffer.duration;
    this.playing.add(source);
    source.onended = () => {
      this.playing.delete(source);
      if (!this.playing.size) this.ui.speaking(false);
    };
    this.ui.speaking(true);
  }

  /** The user started talking over the reply: stop it at once. */
  interrupt() {
    for (const s of this.playing) s.stop();
    this.playing.clear();
    this.playhead = 0;
    this.ui.speaking(false);
  }

  receive(event) {
    this.ui.log("←", event);
    const t = this.ui.transcript;
    switch (event.type) {
      case "input_audio_buffer.speech_started":
        this.interrupt();
        t.set(event.item_id, "user", "", "…");
        break;
      case "input_audio_buffer.committed":
        t.line(event.item_id, "user");
        break;
      case "conversation.item.input_audio_transcription.delta": {
        const line = t.line(event.item_id, "user");
        t.set(event.item_id, "user", line.text.textContent + (event.delta || ""), event.stash || "");
        break;
      }
      case "conversation.item.input_audio_transcription.completed":
        t.set(event.item_id, "user", event.transcript.trim() || "(nothing heard)");
        break;
      case "response.output_audio_transcript.delta":
      case "response.output_text.delta":
        t.append(event.item_id, "assistant", event.delta);
        break;
      case "response.output_audio.delta":
        this.play(event.delta);
        break;
      case "response.done": {
        this.tokens += event.response?.usage?.total_tokens || 0;
        this.ui.clock(this.elapsed(), this.tokens);
        const item = event.response?.output?.[0]?.id;
        if (event.response?.status === "cancelled" && item) t.note(item, "interrupted");
        break;
      }
      case "error":
        t.error(event.error?.message || "Unknown error");
        break;
      default:
        break;
    }
  }

  /** The server or network ended it (a deliberate stop has already cleaned up). */
  closed(event) {
    if (this.done) return;
    this.release();
    const clean = event.code === 1000 || event.code === 1005;
    this.ui.ended(clean ? null : `The connection closed (${event.code}${event.reason ? `: ${event.reason}` : ""}).`);
  }

  /** The user ended it. */
  stop() {
    if (this.done) return;
    if (this.ws && this.ws.readyState <= WebSocket.OPEN) this.ws.close(1000);
    this.release();
    this.ui.ended(null);
  }

  /** Frees the microphone, speaker and timer; safe to call more than once. */
  release() {
    this.done = true;
    clearInterval(this.timer);
    this.timer = null;
    this.interrupt();
    this.stream?.getTracks().forEach((track) => track.stop());
    this.capture?.port.close();
    if (this.audio && this.audio.state !== "closed") this.audio.close();
    this.stream = this.capture = this.audio = null;
  }
}

export function realtimeTab(family, wanted) {
  const model = modelSelect(family, wanted || DEFAULT_MODEL);
  const voiceOptions = [...VOICES.map((v) => [v, v]), ...NATIVE_VOICES.map((v) => [v, `${v} (Token Plan voice)`])];
  // Token Plan fixes the voice at the start, so it can't change mid-conversation.
  const voice = select("Voice", voiceOptions, "marin");
  const turns = select("Turns", TURNS, "server_vad");
  const search = toggle("Web search");
  const instructions = textarea("Instructions", "You are a friendly voice assistant. Keep answers short and natural.", { rows: "2" });
  const start = runButton("Start conversation");
  start.setAttribute("aria-label", "Start a voice conversation");
  const stop = h("sl-button", { variant: "default", text: "End", disabled: true });
  const talk = h("sl-button", { variant: "primary", outline: true, class: "talk", text: "Hold to talk", hidden: true });
  const fill = h("div", { class: "meter-fill" });
  const meter = h("div", { class: "meter", role: "meter", "aria-label": "Microphone level", "aria-valuemin": "0", "aria-valuemax": "1" }, fill);
  const state = h("div", { class: "meta voice-state", text: "Not connected." });
  const transcript = transcriptView();
  const typed = input("Type a message", { placeholder: "Press Enter to send", disabled: true });
  const log = eventLog();
  let session = null;

  const settingControls = [model, voice, turns, search, instructions];
  const ui = {
    transcript,
    status: (text) => { state.textContent = text; },
    log: (direction, event) => log.add(direction, event),
    level: (value) => {
      fill.style.transform = `scaleX(${Math.min(1, value * 6)})`;
      meter.setAttribute("aria-valuenow", value.toFixed(2));
    },
    speaking: (on) => { state.classList.toggle("speaking", on); },
    clock: (seconds, tokens) => {
      state.textContent = `Live · ${clock(seconds)} · ${fmt.number(tokens)} tokens${session?.manual ? " · hold the button to talk" : " · just talk"}`;
    },
    connected(manual) {
      stop.disabled = false;
      typed.disabled = false;
      talk.hidden = !manual;
      start.hidden = true;
      ui.clock(0, 0);
    },
    ended(problem) {
      session = null;
      start.hidden = false;
      start.loading = false;
      stop.disabled = true;
      typed.disabled = true;
      talk.hidden = true;
      ui.level(0);
      for (const c of settingControls) c.disabled = false;
      state.classList.remove("speaking");
      state.textContent = problem || "Conversation ended.";
      if (problem) transcript.error(problem);
    },
  };

  start.addEventListener("click", async () => {
    if (session) return;
    start.loading = true;
    for (const c of settingControls) c.disabled = true;
    transcript.clear();
    log.clear();
    session = new VoiceSession(ui);
    try {
      await session.start({
        model: model.value,
        voice: voice.value,
        turns: turns.value,
        search: search.checked,
        instructions: instructions.value.trim(),
      });
    } catch (e) {
      session?.release();
      ui.ended(e.name === "NotAllowedError" ? "Microphone access was refused." : e.message);
    } finally {
      start.loading = false;
    }
  });
  stop.addEventListener("click", () => session?.stop());
  for (const [type, down] of [["pointerdown", true], ["pointerup", false], ["pointerleave", false], ["pointercancel", false]]) {
    talk.addEventListener(type, () => session?.hold(down));
  }
  typed.addEventListener("keydown", (e) => {
    if (e.key !== "Enter" || !typed.value.trim() || !session) return;
    session.say(typed.value.trim());
    typed.value = "";
  });
  onLeave(() => session?.stop());

  return h("div", {},
    panel("Voice conversation",
      "Billed by Token Plan per token of audio and text; session time counts under Usage. Use headphones so the reply isn't picked up by the microphone.",
      h("div", { class: "controls" }, model, voice, turns),
      h("div", { class: "switches" }, search),
      h("div", { class: "fields" }, instructions),
      h("div", { class: "voice-actions" }, start, talk, stop, meter),
      state),
    h("div", { class: "card" }, h("h2", { text: "Conversation" }), transcript.el, typed, log.el));
}
