// Shared helpers for the admin UI. Every element is built with textContent (see h()), never
// innerHTML, so names, prompts and model output can't inject markup.

export const ctx = {
  session: { csrf: null, username: null, source: null },
  // The page being built. Views render into it off-screen; the router shows it only if no
  // newer navigation started meanwhile, so two quick clicks can't interleave their content.
  root: document.createElement("div"),
  // Set by app.js: called when the server says the session is gone.
  onSignedOut: async () => {},
  // Run when the page is left (see onLeave).
  leaving: [],
};

/** Registers `fn` to run when the user navigates away or signs out (e.g. to stop a microphone). */
export function onLeave(fn) {
  ctx.leaving.push(fn);
}

/** Runs and clears the current page's onLeave callbacks. */
export function leavePage() {
  for (const fn of ctx.leaving.splice(0)) {
    try { fn(); } catch (e) { console.error("cleanup failed", e); }
  }
}

export function h(tag, props = {}, ...children) {
  const el = document.createElement(tag);
  for (const [key, value] of Object.entries(props)) {
    if (value === undefined || value === null || value === false) continue;
    if (key === "class") el.className = value;
    else if (key === "text") el.textContent = value;
    else if (key.startsWith("on")) el.addEventListener(key.slice(2), value);
    else el.setAttribute(key, value === true ? "" : value);
  }
  for (const child of children.flat()) {
    if (child === null || child === undefined || child === false) continue;
    el.append(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  return el;
}

export class ApiError extends Error {
  constructor(status, body) {
    super(body?.error?.message || `request failed (${status})`);
    this.status = status;
    this.code = body?.error?.code;
    this.body = body;
  }
}

function headers(method, json) {
  const out = { accept: "application/json" };
  if (json) out["content-type"] = "application/json";
  if (method !== "GET" && ctx.session.csrf) out["x-csrf-token"] = ctx.session.csrf;
  return out;
}

async function signedOutCheck(res, data) {
  if (res.status === 401 && data?.error?.code === "not_signed_in") {
    ctx.session = { csrf: null, username: null, source: null };
    await ctx.onSignedOut();
    return true;
  }
  return false;
}

/** The admin JSON API. */
export async function api(path, { method = "GET", body } = {}) {
  const res = await fetch(`/admin/api/${path}`, {
    method,
    headers: headers(method, body !== undefined),
    body: body === undefined ? undefined : JSON.stringify(body),
    credentials: "same-origin",
  });
  const data = await res.json().catch(() => null);
  if (await signedOutCheck(res, data)) throw new ApiError(res.status, data);
  if (!res.ok) throw new ApiError(res.status, data);
  return data;
}

/**
 * A /v1 call through the admin playground. Returns the raw Response so callers can read audio,
 * streams or JSON. `json` sends a JSON body; `form` a FormData (multipart); `signal` aborts it.
 */
export async function v1(path, { method = "POST", json, form, signal } = {}) {
  const res = await fetch(`/admin/api/playground/${path}`, {
    method,
    headers: headers(method, json !== undefined),
    body: json !== undefined ? JSON.stringify(json) : form,
    credentials: "same-origin",
    signal,
  });
  if (!res.ok) {
    const data = await res.json().catch(() => null);
    if (await signedOutCheck(res, data)) throw new ApiError(res.status, data);
    throw new ApiError(res.status, data);
  }
  return res;
}

let catalog = null;
/** The Models page data (/admin/api/models), fetched once per page load. */
export async function loadCatalog(refresh = false) {
  if (!catalog || refresh) catalog = api("models").catch((e) => { catalog = null; throw e; });
  return catalog;
}

export const fmt = {
  date: (unix) => (unix ? new Date(unix * 1000).toLocaleString() : "—"),
  day: (unix) => new Date(unix * 1000).toISOString().slice(0, 10),
  bytes(n) {
    const units = ["B", "KB", "MB", "GB", "TB"];
    let i = 0;
    while (n >= 1024 && i < units.length - 1) { n /= 1024; i++; }
    return `${n.toFixed(i ? 1 : 0)} ${units[i]}`;
  },
  number: (n) => Number(n).toLocaleString(undefined, { maximumFractionDigits: 1 }),
  ms: (ms) => (ms < 1000 ? `${Math.round(ms)} ms` : `${(ms / 1000).toFixed(1)} s`),
};

export const KINDS = {
  speech_characters: "Speech (characters)",
  transcription_seconds: "Transcription (seconds)",
  images: "Images",
  videos: "Videos",
  decision_input_tokens: "Decisions (input tokens)",
  realtime_seconds: "Realtime (session seconds)",
  realtime_tokens: "Realtime (tokens)",
};

export function errorLine() {
  return h("p", { class: "error", role: "alert" });
}

export function showError(line, err) {
  line.textContent = err instanceof Error ? err.message : String(err);
}

export function page(title, lede, ...content) {
  ctx.root.replaceChildren(
    ...[h("h1", { text: title }), lede ? h("p", { class: "lede", text: lede }) : null, ...content].filter(Boolean));
}

export async function busy(button, work) {
  button.disabled = true;
  try { return await work(); } finally { button.disabled = false; }
}

export async function copy(text, button) {
  try {
    await navigator.clipboard.writeText(text);
    if (button) {
      const before = button.textContent;
      button.textContent = "Copied";
      setTimeout(() => { button.textContent = before; }, 1200);
    }
  } catch {
    // Clipboard API needs a secure context; leave the text selectable instead.
  }
}

/** A read-only code block with a Copy button. */
export function codeBlock(text, label) {
  const button = h("button", { type: "button", class: "link", text: "Copy" });
  button.addEventListener("click", () => copy(text, button));
  return h("div", { class: "code" },
    h("div", { class: "code-head" }, h("span", { class: "muted", text: label || "" }), button),
    h("pre", {}, h("code", { text })));
}

/** Parses "#/name?a=b" into { name, params }. */
export function hashRoute() {
  const [path, query] = location.hash.replace(/^#\//, "").split("?");
  return { name: path || "overview", params: new URLSearchParams(query || "") };
}
