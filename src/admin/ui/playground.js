// Playground: try each API from the browser. Calls go through /admin/api/playground, which
// runs the real /v1 handlers under the "admin-playground" key label, so they cost Token Plan
// credits and show under Usage like any other key.
//
// Controls are Shoelace web components and the chat is Deep Chat, both vendored
// (scripts/vendor-ui.sh) and loaded only when this page opens.

import { input, modelSelect, panel, runButton, select, textarea, toggle, VOICES } from "./controls.js";
import { ApiError, codeBlock, ctx, fmt, h, loadCatalog, page, v1 } from "./lib.js";
import { realtimeTab } from "./voice.js";

const SHOELACE = "/admin/vendor/shoelace-2.20.1.js";
const DEEP_CHAT = "/admin/vendor/deep-chat-2.5.1.js";
let vendor = null;
const loadVendor = () => (vendor ??= Promise.all([import(SHOELACE), import(DEEP_CHAT)]));

const TABS = [
  ["chat", "Chat"], ["realtime", "Voice"], ["speech", "Speech"], ["transcription", "Transcription"],
  ["image", "Image"], ["decision", "Decision"], ["video", "Video"],
];
/** The model measured to search reliably (see plan.md, Part C). */
const SEARCH_MODEL = "deepseek-v4.1-flash-1017";

// The last synthesized clip, so Transcription can use it without a file.
let lastClip = null;

export async function playgroundView() {
  const params = new URLSearchParams(location.hash.split("?")[1] || "");
  const active = TABS.some(([id]) => id === params.get("api")) ? params.get("api") : "chat";
  page("Playground", "Try each API with a real request. Every call spends Token Plan credits and counts under Usage as \"Admin playground\".");
  const [catalog] = await Promise.all([loadCatalog(), loadVendor()]);
  const family = (id) => catalog.families.find((f) => f.id === id) || { models: [] };
  const builders = { chat: chatTab, realtime: realtimeTab, speech: speechTab, transcription: transcriptionTab, image: imageTab, decision: decisionTab, video: videoTab };

  const group = h("sl-tab-group", {},
    TABS.map(([id, title]) => h("sl-tab", { slot: "nav", panel: id, active: id === active, text: title })),
    TABS.map(([id]) => h("sl-tab-panel", { name: id, active: id === active },
      builders[id](family(id), id === active ? params.get("model") : null, params))));
  // Keep the address in step without re-rendering (replaceState fires no hashchange).
  group.addEventListener("sl-tab-show", (e) => history.replaceState(null, "", `#/playground?api=${e.detail.name}`));
  ctx.root.append(group);
}

/** Runs `work` with the button spinning; one run at a time. */
function onRun(button, work) {
  button.addEventListener("click", async () => {
    if (button.loading) return;
    button.loading = true;
    try { await work(); } finally { button.loading = false; }
  });
}

/** Yields each JSON event of a `data:` SSE stream (OpenAI and Token Plan framing alike). */
async function* sseEvents(res) {
  const reader = res.body.getReader();
  const decoder = new TextDecoder();
  let buffer = "";
  for (;;) {
    const { value, done } = await reader.read();
    if (done) break;
    buffer += decoder.decode(value, { stream: true });
    let cut;
    while ((cut = buffer.indexOf("\n")) >= 0) {
      const line = buffer.slice(0, cut).trim();
      buffer = buffer.slice(cut + 1);
      if (!line.startsWith("data:")) continue;
      const payload = line.slice(5).trim();
      if (!payload || payload === "[DONE]") continue;
      try { yield JSON.parse(payload); } catch { /* not JSON: skip */ }
    }
  }
}

function escapeHtml(text) {
  return text.replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
}

/**
 * Splits streamed content into thinking and answer for models that put their reasoning inline
 * as a leading <think>…</think> block (Token Plan's own models use separate reasoning fields).
 * Returns a function taking a content delta and returning the new { thinking, answer } text.
 */
function thinkSplitter() {
  let raw = "", sentThinking = 0, sentAnswer = 0;
  return (delta) => {
    raw += delta;
    let thinking = "", answer = raw;
    const lead = raw.trimStart();
    if ("<think>".startsWith(lead) && lead.length < 7) {
      answer = ""; // could still become a <think> tag: hold it back
    } else if (lead.startsWith("<think>")) {
      const body = lead.slice(7);
      const end = body.indexOf("</think>");
      thinking = end < 0 ? body : body.slice(0, end);
      answer = end < 0 ? "" : body.slice(end + 8).trimStart();
      // Hold back a partial closing tag at the end of the thinking.
      if (end < 0) for (let n = 7; n > 0; n--) if (thinking.endsWith("</think>".slice(0, n))) { thinking = thinking.slice(0, -n); break; }
    }
    const out = { thinking: thinking.slice(sentThinking), answer: answer.slice(sentAnswer) };
    sentThinking = Math.max(sentThinking, thinking.length);
    sentAnswer = Math.max(sentAnswer, answer.length);
    return out;
  };
}

let thinkingIds = 0;
/** Which thinking blocks the user has expanded, so re-rendering while streaming keeps them open. */
const openThinking = new Set();

/**
 * A collapsed "Thinking" message in the chat, added before the answer and updated in place as
 * reasoning streams in. Its text is HTML-escaped; Deep Chat styles it through htmlClassUtilities
 * (no inline styles, which the CSP forbids).
 */
function thinkingMessage(chat) {
  const id = String(++thinkingIds);
  const started = performance.now();
  let text = "", index = null, done = false, timer = null, took = 0;
  const html = () => {
    const label = done ? `Thought for ${fmt.ms(took)}` : "Thinking…";
    return `<details class="thinking" data-think="${id}"${openThinking.has(id) ? " open" : ""}>` +
      `<summary class="thinking-summary">${label}</summary><div class="thinking-text">${escapeHtml(text)}</div></details>`;
  };
  const render = () => {
    timer = null;
    if (index === null) {
      chat.addMessage({ role: "ai", html: html() });
      index = chat.getMessages().length - 1;
    } else {
      chat.updateMessage({ html: html() }, index);
    }
  };
  return {
    get text() { return text; },
    get took() { return took; },
    add(delta) {
      // Once finished the block is frozen: updating a Deep Chat message while the answer is
      // streaming below it breaks Deep Chat's stream (the bubble outlives a reset, input locks).
      if (!delta || done) return;
      text += delta;
      if (index === null) render();
      else timer ??= setTimeout(render, 120); // throttle re-renders while streaming
    },
    /** Freezes the block as "Thought for …". Call before the answer's first text; repeats are no-ops. */
    finish() {
      if (done || index === null) { done = true; return; }
      done = true;
      took = performance.now() - started;
      clearTimeout(timer);
      render();
    },
  };
}

/** A result panel: status, rendered output, the request sent and the raw response. */
function resultPanel() {
  const status = h("div", { class: "meta" });
  const output = h("div", { class: "output" });
  const request = h("div");
  const raw = h("div");
  const el = h("div", { class: "card result", hidden: true }, h("h2", { text: "Result" }), status, output, request, raw);
  const details = (summary, text) => h("sl-details", { summary }, codeBlock(text));
  return {
    el,
    start(path, body) {
      el.hidden = false;
      status.replaceChildren(h("sl-spinner"), `POST /v1/${path}…`);
      output.replaceChildren();
      raw.replaceChildren();
      request.replaceChildren(details(`Request: POST /v1/${path}`,
        typeof body === "string" ? body : JSON.stringify(body, null, 2)));
      return performance.now();
    },
    done(started, note) {
      status.replaceChildren(h("sl-badge", { variant: "success", text: "done" }),
        `in ${fmt.ms(performance.now() - started)}${note ? ` · ${note}` : ""}`);
    },
    fail(err) {
      el.hidden = false;
      status.replaceChildren(h("sl-alert", { variant: "danger", open: true, text: err instanceof Error ? err.message : String(err) }));
      if (err instanceof ApiError && err.body) this.raw(err.body);
    },
    show(...nodes) { output.replaceChildren(...nodes); },
    raw(json) { raw.replaceChildren(details("Raw response", JSON.stringify(json, null, 2))); },
  };
}


// ---- chat: Chat Completions or Responses, optional web search ---------------------------

function chatTab(family, wanted, params) {
  const api = h("sl-radio-group", { label: "API", value: params.get("mode") === "responses" ? "responses" : "completions" },
    h("sl-radio-button", { value: "completions", text: "Chat Completions" }),
    h("sl-radio-button", { value: "responses", text: "Responses" }));
  const model = modelSelect(family, wanted);
  const stream = toggle("Stream", true);
  const search = toggle("Web search");
  const force = toggle("Always search first", true);
  const maxSearches = input("Max searches", { type: "number", min: "1", max: "5", value: "2", class: "short" });
  const thinking = select("Thinking", [["default", "Model default"], ["on", "On"], ["off", "Off"]], "default",
    { "help-text": "Shown collapsed above each answer" });
  const thinkingParam = () => (thinking.value === "default" ? {} : { enable_thinking: thinking.value === "on" });
  const system = textarea("Instructions (system prompt, optional)", "", { rows: "2" });
  const hint = h("p", { class: "hint-line" });
  const reset = h("sl-button", { size: "small", class: "row-action", text: "New conversation" });
  const activity = h("div", { class: "activity" }, h("p", { class: "muted", text: "Each reply's timing, tokens, searches and raw request appear here." }));
  const history = [];
  // The reply in flight, so New conversation and Deep Chat's Stop button can cancel it.
  let active = null;

  const sync = () => {
    const responses = api.value === "responses";
    search.disabled = !responses;
    if (!responses) search.checked = false;
    force.hidden = maxSearches.hidden = !search.checked;
    hint.replaceChildren();
    if (!responses) hint.textContent = "Web search needs the Responses API.";
    else if (search.checked && model.value !== SEARCH_MODEL) {
      const use = h("sl-button", { size: "small", variant: "text", text: `Use ${SEARCH_MODEL}` });
      use.addEventListener("click", () => { model.value = SEARCH_MODEL; sync(); });
      hint.append(`Web search works best with ${SEARCH_MODEL}. `, use);
    }
  };
  for (const el of [api, search, model]) el.addEventListener("sl-change", sync);

  const chat = document.createElement("deep-chat");
  chat.introMessage = { text: "Ask anything. Every reply spends Token Plan credits." };
  chat.textInput = { placeholder: { text: "Message…" } };
  // Model output is rendered as markdown with raw HTML off; the CSP also blocks inline script.
  chat.remarkable = { html: false, breaks: true, typographer: false, linkTarget: "_blank" };
  chat.errorMessages = { displayServiceErrorMessages: true };
  chat.chatStyle = {
    width: "100%", height: "var(--chat-height, 560px)", border: "1px solid var(--border)", borderRadius: "10px",
    backgroundColor: "var(--card)", fontFamily: "inherit",
  };
  chat.htmlClassUtilities = {
    thinking: { styles: { default: { margin: "0", fontSize: "13px", color: "var(--muted)" } } },
    "thinking-summary": { styles: { default: { cursor: "pointer", fontWeight: "600", userSelect: "none" } } },
    "thinking-text": { styles: { default: {
      whiteSpace: "pre-wrap", marginTop: "8px", paddingLeft: "10px", borderLeft: "2px solid var(--border)",
      maxHeight: "320px", overflowY: "auto",
    } } },
  };
  chat.messageStyles = {
    default: {
      user: { bubble: { backgroundColor: "var(--accent)", color: "var(--accent-text)" } },
      ai: { bubble: { backgroundColor: "var(--bg)", color: "var(--text)" } },
    },
  };
  chat.addEventListener("render", () => {
    chat.shadowRoot?.addEventListener("toggle", (e) => {
      const id = e.target?.dataset?.think;
      if (id) (e.target.open ? openThinking.add(id) : openThinking.delete(id));
    }, true);
  }, { once: true });
  chat.connect = {
    stream: true,
    handler: async (body, signals) => {
      const text = body.messages?.at(-1)?.text ?? "";
      history.push({ role: "user", content: text });
      const turn = h("div", { class: "turn" }, h("div", { class: "meta" }, h("sl-spinner"), "Working…"));
      activity.prepend(turn);
      if (activity.lastElementChild?.tagName === "P") activity.lastElementChild.remove();
      const controller = new AbortController();
      let settle;
      active = { controller, done: new Promise((r) => { settle = r; }) };
      if (signals.stopClicked) signals.stopClicked.listener = () => controller.abort();
      // The answer bubble opens on its first text, so a thinking message added first sits above it.
      let opened = false;
      const out = {
        text(delta) {
          if (!delta) return;
          if (!opened) { signals.onOpen(); opened = true; }
          signals.onResponse({ text: delta });
        },
      };
      const think = thinkingMessage(chat);
      try {
        const reply = api.value === "responses"
          ? await viaResponses(out, think, turn, controller.signal)
          : await viaCompletions(out, think, turn, controller.signal);
        think.finish();
        history.push({ role: "assistant", content: reply });
      } catch (e) {
        think.finish();
        history.pop();
        const stopped = e.name === "AbortError";
        turn.replaceChildren(stopped
          ? h("div", { class: "meta", text: "Stopped." })
          : h("sl-alert", { variant: "danger", open: true, text: e.message }));
        if (!stopped) {
          if (!opened) { signals.onOpen(); opened = true; }
          signals.onResponse({ error: e.message });
        }
      }
      if (!opened) signals.onOpen();
      signals.onClose();
      active = null;
      settle();
    },
  };

  async function viaCompletions(out, think, turn, signal) {
    const messages = [...(system.value.trim() ? [{ role: "system", content: system.value }] : []), ...history];
    const body = { model: model.value, messages, stream: stream.checked, ...thinkingParam() };
    if (body.stream) body.stream_options = { include_usage: true };
    const started = performance.now();
    const res = await v1("chat/completions", { json: body, signal });
    let reply = "", usage = null, last = null;
    const split = thinkSplitter();
    const content = (delta) => {
      const part = split(delta);
      think.add(part.thinking);
      if (part.answer) { think.finish(); reply += part.answer; out.text(part.answer); }
    };
    if (body.stream) {
      for await (const event of sseEvents(res)) {
        last = event;
        const delta = event.choices?.[0]?.delta;
        think.add(delta?.reasoning_content);
        if (delta?.content) content(delta.content);
        if (event.usage) usage = event.usage;
      }
    } else {
      last = await res.json();
      think.add(last.choices?.[0]?.message?.reasoning_content);
      content(last.choices?.[0]?.message?.content ?? "");
      usage = last.usage;
    }
    think.finish();
    renderTurn(turn, {
      endpoint: "chat/completions", started, body, raw: last, think,
      tokens: usage ? `${usage.prompt_tokens} in · ${usage.completion_tokens} out` : null,
    });
    return reply;
  }

  async function viaResponses(out, think, turn, signal) {
    const body = {
      model: model.value, input: history.map((m) => ({ role: m.role, content: m.content })),
      stream: stream.checked, ...thinkingParam(),
    };
    if (system.value.trim()) body.instructions = system.value;
    if (search.checked) {
      body.tools = [{ type: "web_search" }];
      body.tool_choice = force.checked ? "required" : "auto";
      body.max_tool_calls = Math.min(5, Math.max(1, Number(maxSearches.value) || 2));
    }
    const started = performance.now();
    const searches = h("div");
    turn.replaceChildren(h("div", { class: "meta" }, h("sl-spinner"), "Working…"), searches);
    const showSearch = (item) => {
      const sources = item.action?.sources || [];
      searches.append(h("div", { class: "search" },
        h("strong", { text: `Searched: ${item.action?.query ?? "(no query)"}` }),
        sources.length
          ? h("ol", {}, sources.slice(0, 8).map((s) => h("li", {},
              h("a", { href: s.url, target: "_blank", rel: "noopener noreferrer", text: s.url }))))
          : null));
    };
    const res = await v1("responses", { json: body, signal });
    let reply = "", final = null;
    const answer = (delta) => { if (delta) { think.finish(); reply += delta; out.text(delta); } };
    if (body.stream) {
      for await (const event of sseEvents(res)) {
        if (event.type === "response.output_text.delta") {
          answer(event.delta);
        } else if (event.type === "response.reasoning_text.delta" || event.type === "response.reasoning_summary_text.delta") {
          think.add(event.delta);
        } else if (event.type === "response.output_item.done" && event.item?.type === "web_search_call") {
          showSearch(event.item);
        } else if (event.type === "response.completed" || event.type === "response.incomplete") {
          final = event.response;
        } else if (event.type === "response.failed" || event.type === "error") {
          throw new Error(event.response?.error?.message || event.error?.message || event.message || "the response failed");
        }
      }
    } else {
      final = await res.json();
      for (const item of final.output || []) {
        if (item.type === "web_search_call") showSearch(item);
        if (item.type === "reasoning") {
          think.add([...(item.content || []), ...(item.summary || [])].map((c) => c.text || "").join("\n"));
        }
        if (item.type === "message") {
          answer((item.content || []).filter((c) => c.type === "output_text").map((c) => c.text).join(""));
        }
      }
    }
    const usage = final?.usage;
    const count = usage?.x_tools?.web_search?.count;
    renderTurn(turn, {
      endpoint: "responses", started, body, raw: final, searches, think,
      tokens: usage ? `${usage.input_tokens} in · ${usage.output_tokens} out` : null,
      extra: count ? `${count} web search${count === 1 ? "" : "es"} billed` : null,
    });
    return reply;
  }

  function renderTurn(turn, { endpoint, started, body, raw, tokens, extra, searches, think }) {
    const thought = think?.text ? ` · thought ${fmt.ms(think.took)} (${fmt.number(think.text.length)} chars)` : "";
    // replaceChildren would print a null as "null" (h() skips them; this doesn't).
    turn.replaceChildren(...[
      h("div", { class: "meta" },
        h("sl-badge", { variant: "neutral", text: endpoint === "responses" ? "Responses" : "Chat Completions" }),
        `${body.model} · ${fmt.ms(performance.now() - started)}`, tokens ? ` · ${tokens}` : null, thought, extra ? ` · ${extra}` : null),
      searches || null,
      h("sl-details", { summary: `Request: POST /v1/${endpoint}` }, codeBlock(JSON.stringify(body, null, 2))),
      raw ? h("sl-details", { summary: "Raw response (last event when streaming)" }, codeBlock(JSON.stringify(raw, null, 2))) : null].filter(Boolean));
  }

  reset.addEventListener("click", async () => {
    // Clearing Deep Chat mid-stream leaves the half-written bubble behind and locks the input,
    // so stop the reply and let it close first.
    if (active) {
      active.controller.abort();
      await active.done;
    }
    history.length = 0;
    chat.clearMessages();
    activity.replaceChildren(h("p", { class: "muted", text: "New conversation." }));
  });
  sync();
  return h("div", {},
    panel("Chat", "Text models are billed in tokens by Token Plan (not counted under Usage); each web search is billed too.",
      h("div", { class: "controls" }, api, model, thinking, maxSearches),
      h("div", { class: "switches" }, stream, search, force, reset),
      h("div", { class: "fields" }, hint, system)),
    h("div", { class: "chat-layout" }, chat, h("div", { class: "card activity-card" }, h("h2", { text: "Activity" }), activity)));
}

// ---- speech -------------------------------------------------------------------------------

function speechTab(family, wanted) {
  const result = resultPanel();
  const model = modelSelect(family, wanted);
  const voice = select("Voice", VOICES.map((v) => [v, v]), "alloy", { "help-text": "OpenAI names map to Qwen voices" });
  const format = select("Format", ["mp3", "wav", "opus", "aac", "flac"].map((f) => [f, f]), "mp3");
  const speed = input("Speed", { type: "number", min: "0.5", max: "2", step: "0.1", value: "1", class: "short" });
  const text = textarea("Text", "Hello! This is the token plan gateway speaking.", { rows: "3", maxlength: "4096" });
  const instructions = input("Instructions (optional)", { placeholder: "e.g. cheerful, a little fast" });
  const run = runButton("Synthesize");
  onRun(run, async () => {
    if (!text.value.trim()) return result.fail(new Error("Enter some text."));
    const body = { model: model.value, voice: voice.value, input: text.value, response_format: format.value, speed: Number(speed.value) };
    if (instructions.value.trim()) body.instructions = instructions.value;
    const started = result.start("audio/speech", body);
    try {
      const res = await v1("audio/speech", { json: body });
      const blob = await res.blob();
      const url = URL.createObjectURL(blob);
      lastClip = { blob, format: body.response_format };
      result.show(
        h("audio", { controls: true, autoplay: true, src: url }),
        h("p", {}, h("a", { href: url, download: `speech.${body.response_format}`, text: "Download" }),
          h("span", { class: "muted", text: ` · ${fmt.bytes(blob.size)}, ${res.headers.get("content-type")} · ` }),
          h("a", { href: "#/playground?api=transcription&source=last", text: "Transcribe this clip" })));
      result.done(started, `${body.input.length} characters`);
    } catch (e) { result.fail(e); }
  });
  return h("div", {},
    panel("Text to speech", "Billed per character.",
      h("div", { class: "controls" }, model, voice, format, speed),
      h("div", { class: "fields" }, text, instructions), run),
    result.el);
}

// ---- transcription ------------------------------------------------------------------------

function transcriptionTab(family, wanted, params) {
  const result = resultPanel();
  const model = modelSelect(family, wanted);
  const language = input("Language (optional)", { placeholder: "en", maxlength: "8", class: "short" });
  const format = select("Response format", ["json", "verbose_json", "text", "srt", "vtt"].map((f) => [f, f]), "json");
  const prompt = input("Prompt (optional)", { placeholder: "names or terms that appear in the audio", maxlength: "400" });
  const source = h("sl-radio-group", { label: "Audio", value: params.get("source") === "last" && lastClip ? "last" : "file" },
    h("sl-radio-button", { value: "file", text: "Upload" }),
    h("sl-radio-button", { value: "last", text: "Last speech clip", disabled: !lastClip }),
    h("sl-radio-button", { value: "record", text: "Record" }));
  const file = h("input", { type: "file", accept: "audio/*,video/*" });
  const record = h("sl-button", { text: "Start recording" });
  const note = h("span", { class: "muted" });
  let recorded = null, recorder = null;
  record.addEventListener("click", async () => {
    if (recorder) return recorder.stop();
    try {
      const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
      const chunks = [];
      recorder = new MediaRecorder(stream);
      recorder.ondataavailable = (e) => chunks.push(e.data);
      recorder.onstop = () => {
        stream.getTracks().forEach((t) => t.stop());
        recorded = new Blob(chunks, { type: recorder.mimeType || "audio/webm" });
        recorder = null;
        record.textContent = "Record again";
        note.textContent = `Recorded ${fmt.bytes(recorded.size)}.`;
      };
      recorder.start();
      record.textContent = "Stop recording";
      note.textContent = "Recording…";
    } catch (e) { note.textContent = `Microphone unavailable: ${e.message}`; }
  });
  const sync = () => {
    file.hidden = source.value !== "file";
    record.hidden = source.value !== "record";
    note.textContent = source.value === "last" && lastClip ? `${lastClip.format}, ${fmt.bytes(lastClip.blob.size)}` : "";
  };
  source.addEventListener("sl-change", sync);
  sync();

  const run = runButton("Transcribe");
  onRun(run, async () => {
    let blob = null, name = "audio";
    if (source.value === "file") { blob = file.files[0]; name = blob?.name; }
    if (source.value === "last" && lastClip) { blob = lastClip.blob; name = `speech.${lastClip.format}`; }
    if (source.value === "record") { blob = recorded; name = "recording.webm"; }
    if (!blob) return result.fail(new Error("Choose an audio source first."));
    const form = new FormData();
    form.append("model", model.value);
    form.append("response_format", format.value);
    if (format.value === "verbose_json") form.append("timestamp_granularities[]", "word");
    if (language.value.trim()) form.append("language", language.value.trim());
    if (prompt.value.trim()) form.append("prompt", prompt.value.trim());
    form.append("file", blob, name);
    const summary = [...form.entries()].map(([k, v]) => `${k}=${v instanceof Blob ? `<${name}, ${fmt.bytes(v.size)}>` : v}`).join("\n");
    const started = result.start("audio/transcriptions", `multipart/form-data\n${summary}`);
    try {
      const res = await v1("audio/transcriptions", { form });
      if ((res.headers.get("content-type") || "").includes("json")) {
        const json = await res.json();
        result.show(h("div", { class: "answer", text: json.text }));
        result.raw(json);
        result.done(started, json.usage ? `${json.usage.seconds} s of audio` : "");
      } else {
        result.show(h("pre", { class: "answer", text: await res.text() }));
        result.done(started, res.headers.get("content-type"));
      }
    } catch (e) { result.fail(e); }
  });
  return h("div", {},
    panel("Speech to text", "Billed per second of audio.",
      h("div", { class: "controls" }, model, format, language),
      h("div", { class: "fields" }, source, h("div", { class: "file-row" }, file, record, note), prompt), run),
    result.el);
}

// ---- image --------------------------------------------------------------------------------

function imageTab(family, wanted) {
  const result = resultPanel();
  const model = modelSelect(family, wanted);
  const size = select("Size", ["1024x1024", "1536x1024", "1024x1536", "1280x720", "auto"].map((s) => [s, s]), "1024x1024");
  const format = select("Format", ["png", "jpeg", "webp"].map((f) => [f, f]), "png");
  const count = input("Images", { type: "number", min: "1", max: "4", value: "1", class: "short" });
  const prompt = textarea("Prompt", "A red paper lantern on a wooden table, flat illustration", { rows: "3" });
  const run = runButton("Generate");
  onRun(run, async () => {
    if (!prompt.value.trim()) return result.fail(new Error("Enter a prompt."));
    const body = { model: model.value, prompt: prompt.value, size: size.value, output_format: format.value, n: Number(count.value) };
    const started = result.start("images/generations", body);
    try {
      const json = await (await v1("images/generations", { json: body })).json();
      const ext = json.output_format || "png";
      const mime = ext === "jpeg" ? "image/jpeg" : `image/${ext}`;
      result.show(h("div", { class: "images" }, json.data.map((d, i) => {
        const src = d.b64_json ? `data:${mime};base64,${d.b64_json}` : d.url;
        return h("figure", {}, h("img", { src, alt: body.prompt }),
          h("figcaption", {}, h("a", { href: src, download: `image-${i + 1}.${ext}`, text: "Download" })));
      })));
      result.raw({ ...json, data: json.data.map((d) => (d.b64_json ? { b64_json: `<${d.b64_json.length} base64 characters>` } : d)) });
      result.done(started, `${json.data.length} image(s), ${json.size || body.size}`);
    } catch (e) { result.fail(e); }
  });
  return h("div", {},
    panel("Image generation", "Billed per image (roughly 30–60 s each).",
      h("div", { class: "controls" }, model, size, format, count), h("div", { class: "fields" }, prompt), run),
    result.el);
}

// ---- decision -----------------------------------------------------------------------------

const EXAMPLE_QUESTIONS = [
  { type: "predicate", name: "damaged", instructions: "Does the customer report a damaged item?" },
  { type: "choice", name: "team", instructions: "Which team should handle this?",
    choices: [{ value: "billing", description: "Refunds and payments" }, { value: "shipping", description: "Delivery and damage" }, { value: "support", description: "How to use the product" }] },
  { type: "score", name: "urgency", instructions: "How urgent is this?", levels: [{ label: "low" }, { label: "medium" }, { label: "high" }] },
];

function decisionTab(family, wanted) {
  const result = resultPanel();
  const model = modelSelect(family, wanted);
  const text = textarea("Input", "My order arrived with a cracked screen and I want my money back.", { rows: "3" });
  const questions = textarea("Questions (JSON, OpenAI Decisions format)", JSON.stringify(EXAMPLE_QUESTIONS, null, 2), { rows: "12", resize: "vertical", class: "code-input", spellcheck: "false" });
  const run = runButton("Decide");
  onRun(run, async () => {
    let parsed;
    try { parsed = JSON.parse(questions.value); } catch (e) { return result.fail(new Error(`Questions aren't valid JSON: ${e.message}`)); }
    const body = { model: model.value, input: text.value, questions: parsed };
    const started = result.start("decisions", body);
    try {
      const json = await (await v1("decisions", { json: body })).json();
      const pct = (x) => `${(x * 100).toFixed(0)}%`;
      const answer = (a) => {
        if (a.type === "predicate") return `${(a.probability * 100).toFixed(1)}% likely`;
        if (a.type === "choice") return `${a.choice} (confidence ${pct(a.confidence)})`;
        if (a.type === "score") return `${a.score.toFixed(2)} of ${a.probabilities.length - 1} (confidence ${pct(a.confidence)})`;
        return "refused";
      };
      const spread = (a) => (a.probabilities || []).map((p) => `${p.label ?? p.value}: ${pct(p.probability)}`).join(", ");
      result.show(h("table", {},
        h("tr", {}, ["Question", "Type", "Answer", "Spread"].map((t) => h("th", { text: t }))),
        json.answers.map((a, i) => h("tr", {},
          h("td", { text: a.name ?? `#${i + 1}` }), h("td", { text: a.type }),
          h("td", { text: answer(a) }), h("td", { class: "muted", text: spread(a) })))));
      result.raw(json);
      result.done(started, `${json.usage.input_tokens} input tokens`);
    } catch (e) { result.fail(e); }
  });
  return h("div", {},
    panel("Decisions", "Billed per input token; fast (well under a second).",
      h("div", { class: "controls" }, model), h("div", { class: "fields" }, text, questions), run),
    result.el);
}

// ---- video --------------------------------------------------------------------------------

function videoTab(family, wanted) {
  const result = resultPanel();
  const model = modelSelect(family, wanted);
  const seconds = input("Length (seconds)", { type: "number", min: "2", max: "45", value: "4", class: "short" });
  const size = select("Size", ["854x480", "1280x720", "720x1280", "1920x1080"].map((s) => [s, s]), "854x480");
  const prompt = textarea("Prompt", "A red paper lantern drifting over a calm lake at dusk", { rows: "3" });
  const run = runButton("Generate video");
  onRun(run, async () => {
    if (!prompt.value.trim()) return result.fail(new Error("Enter a prompt."));
    const body = { model: model.value, prompt: prompt.value, seconds: String(seconds.value), size: size.value };
    if (!confirm(`Generate a ${body.seconds}-second ${body.size} video? Video is the most expensive API, and a started job can't be cancelled.`)) return;
    const started = result.start("videos", body);
    try {
      let video = await (await v1("videos", { json: body })).json();
      const line = h("p", { text: `${video.id}: ${video.status}` });
      result.show(line);
      // Poll until done, or until this page is left (the Videos page and the gateway's own
      // poller keep tracking it).
      while ((video.status === "queued" || video.status === "in_progress") && document.body.contains(result.el)) {
        await new Promise((r) => setTimeout(r, 10_000));
        video = await (await v1(`videos/${encodeURIComponent(video.id)}`, { method: "GET" })).json();
        line.textContent = `${video.id}: ${video.status.replace("_", " ")} · ${fmt.ms(performance.now() - started)} so far`;
      }
      result.raw(video);
      if (video.status === "completed") {
        const src = `/admin/api/playground/videos/${encodeURIComponent(video.id)}/content`;
        result.show(h("video", { controls: true, src }), h("p", {}, h("a", { href: src, download: `${video.id}.mp4`, text: "Download" })));
        result.done(started, `${video.seconds} s, ${video.size}`);
      } else if (video.status === "failed") {
        result.fail(new Error(video.error?.message || "the video failed"));
      }
    } catch (e) { result.fail(e); }
  });
  return h("div", {},
    panel("Video generation", "The most expensive API: confirm before each job. Results also appear on the Videos page.",
      h("div", { class: "controls" }, model, seconds, size), h("div", { class: "fields" }, prompt), run),
    result.el);
}
