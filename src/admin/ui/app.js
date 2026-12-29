// qwen-token-plan-gateway admin UI: routing, sign-in and the management pages. Plain DOM, no
// dependencies; helpers are in lib.js, the Models and Playground pages in their own modules.

import { ApiError, KINDS, api, busy, ctx, errorLine, fmt, h, hashRoute, leavePage, page, showError } from "./lib.js";
import { modelsView } from "./models.js";
import { playgroundView } from "./playground.js";

const app = document.getElementById("app");
const top = document.querySelector(".top");

// Shoelace's dark theme applies under .sl-theme-dark; follow the OS setting like app.css does.
const dark = matchMedia("(prefers-color-scheme: dark)");
const applyTheme = () => document.documentElement.classList.toggle("sl-theme-dark", dark.matches);
dark.addEventListener("change", applyTheme);
applyTheme();

// ---- signed-out views -------------------------------------------------------------------

const PRODUCT = "Qwen Token Plan Gateway";
const TITLES = {
  overview: "Overview", models: "Models", playground: "Playground", keys: "Keys",
  usage: "Usage", videos: "Videos", account: "Account",
};

function setTitle(section) {
  document.title = section ? `${section} · ${PRODUCT}` : PRODUCT;
}

/** Logo and product name above the sign-in and setup forms. */
function authBrand() {
  return h("div", { class: "auth-brand" },
    h("img", { src: "/admin/icon.svg", alt: "", width: "56", height: "56" }),
    h("strong", { text: PRODUCT }));
}

function setupView() {
  setTitle("Set up");
  top.hidden = true;
  const err = errorLine();
  const submit = h("button", { class: "primary", type: "submit", text: "Create account" });
  const form = h("form", { class: "stack" },
    h("label", {}, "Setup token",
      h("input", { name: "setup_token", required: true, autocomplete: "off", spellcheck: "false" })),
    h("label", {}, "Username", h("input", { name: "username", required: true, value: "admin", autocomplete: "username" })),
    h("label", {}, "Password (12 characters or more)",
      h("input", { name: "password", type: "password", required: true, minlength: "12", autocomplete: "new-password" })),
    h("label", {}, "Repeat password",
      h("input", { name: "repeat", type: "password", required: true, minlength: "12", autocomplete: "new-password" })),
    err, submit);
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    const data = Object.fromEntries(new FormData(form));
    if (data.password !== data.repeat) return showError(err, "The passwords don't match.");
    busy(submit, async () => {
      try {
        signedIn(await api("setup", { method: "POST", body: {
          setup_token: data.setup_token, username: data.username, password: data.password,
        } }));
      } catch (e) { showError(err, e); }
    });
  });
  app.replaceChildren(h("div", { class: "narrow card" },
    authBrand(),
    h("h1", { text: "Set up the admin account" }),
    h("p", { class: "muted" },
      "The setup token is in the gateway's log (",
      h("span", { class: "mono", text: "docker logs qwen-token-plan-gateway" }),
      "), or run ",
      h("span", { class: "mono", text: "qwen-token-plan-gateway setup-token" }),
      " for a new one. It is valid for one hour."),
    form));
}

function loginView(source) {
  setTitle("Sign in");
  top.hidden = true;
  const err = errorLine();
  const submit = h("button", { class: "primary", type: "submit", text: "Sign in" });
  const form = h("form", { class: "stack" },
    h("label", {}, "Username", h("input", { name: "username", required: true, autocomplete: "username" })),
    h("label", {}, "Password",
      h("input", { name: "password", type: "password", required: true, autocomplete: "current-password" })),
    err, submit);
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    const data = Object.fromEntries(new FormData(form));
    busy(submit, async () => {
      try { signedIn(await api("login", { method: "POST", body: data })); } catch (e) { showError(err, e); }
    });
  });
  app.replaceChildren(h("div", { class: "narrow card" },
    authBrand(),
    h("h1", { text: "Sign in" }),
    source === "config"
      ? h("p", { class: "muted", text: "This account is set in the gateway's configuration." })
      : null,
    form));
  form.querySelector("input").focus();
}

function signedIn(state) {
  ctx.session = { csrf: state.csrf, username: state.username, source: state.account_source ?? ctx.session.source };
  // Changing the hash fires hashchange, which routes; otherwise route now.
  if (location.hash === "" || location.hash === "#/") location.hash = "#/overview";
  else route();
}

// ---- signed-in views --------------------------------------------------------------------

async function overviewView() {
  page("Overview", "What the gateway runs on, and how it's doing.");
  const o = await api("overview");
  const metric = (label, value, note, tone) => h("div", { class: "card" },
    h("div", { class: "metric-label", text: label }),
    h("div", { class: `metric ${tone || ""}`, text: value }),
    note ? h("div", { class: "muted", text: note }) : null);
  const catalog = o.upstream.catalog;
  ctx.root.append(
    h("div", { class: "grid" },
      metric("Token Plan catalog", catalog.ok ? `${catalog.models} models` : "unreachable",
        catalog.ok ? o.upstream.base_url : catalog.error, catalog.ok ? "ok" : "error"),
      metric("ffmpeg", o.ffmpeg.ok ? "available" : "missing", o.ffmpeg.ok ? o.ffmpeg.version : o.ffmpeg.error,
        o.ffmpeg.ok ? "ok" : "error"),
      metric("Videos in progress", String(o.videos_in_flight), "polled until downloaded"),
      metric("Client keys", String(o.keys.managed_active + o.keys.external),
        `${o.keys.managed_active} from this UI, ${o.keys.external} from config`),
      metric("Data directory", fmt.bytes(o.data.bytes), o.data.dir),
      metric("Daily caps per key", `${o.limits.videos_per_day} videos`,
        `${o.limits.images_per_day} images · ${o.limits.realtime_minutes_per_day} realtime minutes`),
      metric("Realtime sessions", String(o.realtime_sessions.length),
        o.realtime_sessions.length
          ? o.realtime_sessions.map((s) => `${s.name} since ${new Date(s.started_at * 1000).toLocaleTimeString()}`).join(", ")
          : `live now; up to ${o.limits.realtime_sessions_per_key} per key`)),
    h("div", { class: "card" },
      h("h2", { text: "Upstream" }),
      h("table", { class: "kv" },
        h("tr", {}, h("th", { text: "Token Plan host" }), h("td", { class: "mono", text: o.upstream.base_url })),
        h("tr", {}, h("th", { text: "Upstream key from" }), h("td", { text: o.upstream.key_source })),
        h("tr", {}, h("th", { text: "Gateway version" }), h("td", { text: o.version })))));
}

async function keysView() {
  page("Client keys", "Keys that may call /v1. Keys made here work at once and can be revoked at any time.");
  const err = errorLine();
  const reveal = h("div");
  const nameInput = h("input", { name: "name", required: true, maxlength: "64", placeholder: "e.g. Mobile app" });
  const submit = h("button", { class: "primary", type: "submit", text: "Create key" });
  const form = h("form", { class: "inline" }, h("label", {}, "Name", nameInput), submit);
  const list = h("div");
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    busy(submit, async () => {
      try {
        const created = await api("keys", { method: "POST", body: { name: nameInput.value } });
        nameInput.value = "";
        err.textContent = "";
        reveal.replaceChildren(secretPanel(created));
        await renderKeys(list, err);
      } catch (e) { showError(err, e); }
    });
  });
  ctx.root.append(reveal, h("div", { class: "card" }, h("h2", { text: "New key" }), form, err), list);
  await renderKeys(list, err);
}

function secretPanel(created) {
  const field = h("input", { readonly: true, value: created.key, "aria-label": "New key" });
  const copy = h("button", { type: "button", text: "Copy" });
  copy.addEventListener("click", async () => {
    field.select();
    try { await navigator.clipboard.writeText(created.key); copy.textContent = "Copied"; } catch { document.execCommand("copy"); }
  });
  return h("div", { class: "secret" },
    h("strong", { text: `Key "${created.name}" created.` }),
    h("p", { class: "muted", text: "Copy it now: it is shown only once, and only its fingerprint is stored." }),
    h("div", { class: "row" }, field, copy));
}

async function renderKeys(container, err) {
  const { managed, external } = await api("keys");
  const rows = managed.map((k) => {
    const nameCell = h("td", { text: k.name });
    const actions = h("td", { class: "actions" });
    if (!k.revoked_at) {
      const rename = h("button", { class: "link", type: "button", text: "Rename" });
      const revoke = h("button", { class: "link danger", type: "button", text: "Revoke" });
      rename.addEventListener("click", () => {
        const input = h("input", { value: k.name, maxlength: "64", "aria-label": "Key name" });
        const save = h("button", { type: "button", text: "Save" });
        const cancel = h("button", { class: "link", type: "button", text: "Cancel" });
        save.addEventListener("click", () => busy(save, async () => {
          try {
            await api(`keys/${encodeURIComponent(k.id)}`, { method: "PATCH", body: { name: input.value } });
            await renderKeys(container, err);
          } catch (e) { showError(err, e); }
        }));
        cancel.addEventListener("click", () => renderKeys(container, err));
        nameCell.replaceChildren(h("div", { class: "row" }, input, save, cancel));
        input.focus();
      });
      revoke.addEventListener("click", () => {
        if (!confirm(`Revoke "${k.name}"? Anything using it stops working immediately.`)) return;
        busy(revoke, async () => {
          try { await api(`keys/${encodeURIComponent(k.id)}`, { method: "DELETE" }); await renderKeys(container, err); }
          catch (e) { showError(err, e); }
        });
      });
      actions.append(rename, revoke);
    }
    return h("tr", {},
      nameCell,
      h("td", { class: "mono", text: k.label }),
      h("td", { text: fmt.date(k.created_at) }),
      h("td", {}, k.revoked_at
        ? h("span", { class: "badge muted", text: `revoked ${fmt.day(k.revoked_at)}` })
        : h("span", { class: "badge good", text: "active" })),
      actions);
  });
  container.replaceChildren(
    h("div", { class: "card" },
      h("h2", { text: "Created here" }),
      rows.length
        ? h("div", { class: "table-wrap" }, h("table", {},
            h("tr", {}, h("th", { text: "Name" }), h("th", { text: "Fingerprint" }), h("th", { text: "Created" }),
              h("th", { text: "Status" }), h("th", {})),
            rows))
        : h("p", { class: "muted", text: "No keys yet." })),
    h("div", { class: "card" },
      h("h2", { text: "From configuration" }),
      h("p", { class: "muted", text: "TPG_API_KEYS, digests, or a file, command or Vault source. Change these where they are set." }),
      external.length
        ? h("table", {}, h("tr", {}, h("th", { text: "Fingerprint" })),
            external.map((k) => h("tr", {}, h("td", { class: "mono", text: k.label }))))
        : h("p", { class: "muted", text: "None." })));
}

async function usageView() {
  const days = Number(new URLSearchParams(location.hash.split("?")[1]).get("days") || 30);
  page("Usage", "What each key used, by UTC day. The gateway counts what it sends; your Token Plan console is the bill.");
  const select = h("select", { "aria-label": "Period" },
    [7, 30, 90].map((d) => h("option", { value: String(d), selected: d === days, text: `Last ${d} days` })));
  select.addEventListener("change", () => { location.hash = `#/usage?days=${select.value}`; });
  ctx.root.append(h("div", { class: "toolbar" }, h("label", {}, "Period", select)));

  const { rows, key_names: names } = await api(`usage?days=${days}`);
  if (!rows.length) {
    ctx.root.append(h("div", { class: "card" }, h("p", { class: "muted", text: "Nothing used in this period." })));
    return;
  }
  const keyName = (label) => names[label] ? `${names[label]} (${label})` : label;
  const totals = new Map();
  for (const r of rows) {
    const id = `${r.key}\u0000${r.kind}`;
    const t = totals.get(id) || { key: r.key, kind: r.kind, requests: 0, units: 0 };
    t.requests += r.requests; t.units += r.units;
    totals.set(id, t);
  }
  const maxByKind = {};
  for (const t of totals.values()) maxByKind[t.kind] = Math.max(maxByKind[t.kind] || 0, t.units);
  const sorted = [...totals.values()].sort((a, b) => a.kind.localeCompare(b.kind) || b.units - a.units);
  ctx.root.append(
    h("div", { class: "card" },
      h("h2", { text: "Totals" }),
      h("div", { class: "table-wrap" }, h("table", {},
        h("tr", {}, h("th", { text: "Kind" }), h("th", { text: "Key" }), h("th", { class: "num", text: "Requests" }),
          h("th", { class: "num", text: "Units" }), h("th", { class: "bar-col" })),
        sorted.map((t) => {
          const bar = h("div", { class: "bar" });
          bar.style.width = `${Math.max(2, (t.units / (maxByKind[t.kind] || 1)) * 100)}%`;
          return h("tr", {},
            h("td", { text: KINDS[t.kind] || t.kind }), h("td", { text: keyName(t.key) }),
            h("td", { class: "num", text: fmt.number(t.requests) }), h("td", { class: "num", text: fmt.number(t.units) }),
            h("td", {}, bar));
        })))),
    h("div", { class: "card" },
      h("h2", { text: "By day" }),
      h("div", { class: "table-wrap" }, h("table", {},
        h("tr", {}, h("th", { text: "Day (UTC)" }), h("th", { text: "Key" }), h("th", { text: "Kind" }),
          h("th", { class: "num", text: "Requests" }), h("th", { class: "num", text: "Units" })),
        rows.map((r) => h("tr", {},
          h("td", { text: fmt.day(r.day) }), h("td", { text: keyName(r.key) }), h("td", { text: KINDS[r.kind] || r.kind }),
          h("td", { class: "num", text: fmt.number(r.requests) }), h("td", { class: "num", text: fmt.number(r.units) })))))));
}

const STATUS_TONE = { completed: "good", in_progress: "warn", queued: "warn", failed: "bad" };

async function videosView() {
  const status = new URLSearchParams(location.hash.split("?")[1]).get("status") || "";
  page("Videos", "Every video task across all keys. The upstream task id is the only record of a billed job.");
  const select = h("select", { "aria-label": "Status" },
    [["", "All"], ["in_progress", "In progress"], ["queued", "Queued"], ["completed", "Completed"], ["failed", "Failed"]]
      .map(([value, text]) => h("option", { value, selected: value === status, text })));
  select.addEventListener("change", () => { location.hash = select.value ? `#/videos?status=${select.value}` : "#/videos"; });
  const err = errorLine();
  ctx.root.append(h("div", { class: "toolbar" }, h("label", {}, "Status", select)), err);

  const { data, key_names: names } = await api(`videos${status ? `?status=${status}` : ""}`);
  if (!data.length) {
    ctx.root.append(h("div", { class: "card" }, h("p", { class: "muted", text: "No videos." })));
    return;
  }
  const rows = data.map((v) => {
    const actions = h("td", { class: "actions" });
    if (v.status === "completed") {
      actions.append(h("a", { class: "button", href: `/admin/api/videos/${encodeURIComponent(v.id)}/content`, text: "Download" }));
    }
    const del = h("button", { class: "link danger", type: "button", text: "Delete" });
    del.addEventListener("click", () => {
      const running = v.status === "queued" || v.status === "in_progress";
      const note = running ? " It is still running upstream and is billed anyway; Token Plan can't cancel it." : "";
      if (!confirm(`Delete ${v.id}?${note}`)) return;
      busy(del, async () => {
        try { await api(`videos/${encodeURIComponent(v.id)}`, { method: "DELETE" }); await route(); }
        catch (e) { showError(err, e); }
      });
    });
    actions.append(del);
    return h("tr", {},
      h("td", { text: fmt.date(v.created_at) }),
      h("td", { text: names[v.key] || v.key }),
      h("td", { text: `${v.model} → ${v.upstream_model}` }),
      h("td", {}, h("span", { class: `badge ${STATUS_TONE[v.status] || "muted"}`, text: v.status.replace("_", " ") }),
        v.error ? h("div", { class: "muted", text: v.error.message }) : null),
      h("td", { text: `${v.seconds}s · ${v.size}` }),
      h("td", { class: "clip", title: v.prompt, text: v.prompt }),
      h("td", { class: "mono", text: v.task_id }),
      actions);
  });
  ctx.root.append(h("div", { class: "card table-wrap" }, h("table", {},
    h("tr", {}, ["Created", "Key", "Model", "Status", "Length", "Prompt", "Upstream task", ""].map((t) => h("th", { text: t }))),
    rows)));
}

function accountView() {
  page("Account", null);
  const card = h("div", { class: "card" },
    h("h2", { text: ctx.session.username || "Admin" }),
    h("p", { class: "muted", text: ctx.session.source === "config"
      ? "This account is set in the gateway's configuration (TPG_ADMIN_PASSWORD or TPG_ADMIN_PASSWORD_HASH). Change it there."
      : "Created on the setup page and stored in the gateway's database." }));
  ctx.root.append(card);
  if (ctx.session.source === "config") return;
  const err = errorLine();
  const done = h("p", { class: "ok" });
  const submit = h("button", { class: "primary", type: "submit", text: "Change password" });
  const form = h("form", { class: "stack" },
    h("label", {}, "Current password",
      h("input", { name: "current_password", type: "password", required: true, autocomplete: "current-password" })),
    h("label", {}, "New password (12 characters or more)",
      h("input", { name: "new_password", type: "password", required: true, minlength: "12", autocomplete: "new-password" })),
    err, done, submit);
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    const data = Object.fromEntries(new FormData(form));
    busy(submit, async () => {
      try {
        await api("password", { method: "POST", body: data });
        form.reset();
        err.textContent = "";
        done.textContent = "Password changed. Other sessions were signed out.";
      } catch (e) { done.textContent = ""; showError(err, e); }
    });
  });
  ctx.root.append(h("div", { class: "card" }, h("h2", { text: "Change password" }), form));
}

// ---- routing ----------------------------------------------------------------------------

const ROUTES = {
  overview: overviewView, models: modelsView, playground: playgroundView,
  keys: keysView, usage: usageView, videos: videosView, account: accountView,
};

async function route() {
  if (!ctx.session.csrf) return;
  const { name } = hashRoute();
  setTitle(TITLES[name] || TITLES.overview);
  const view = ROUTES[name] || overviewView;
  leavePage();
  top.hidden = false;
  top.querySelector(".who").textContent = ctx.session.username || "";
  for (const a of top.querySelectorAll("nav a")) a.classList.toggle("active", a.getAttribute("href") === `#/${name}`);
  const mine = (ctx.root = h("div"));
  try {
    await view();
  } catch (e) {
    if (e instanceof ApiError && e.code === "not_signed_in") return;
    mine.append(h("p", { class: "error", role: "alert", text: e.message }));
  }
  if (ctx.root === mine) app.replaceChildren(mine);
}

async function boot() {
  const state = await api("state").catch((e) => ({ mode: "error", error: e }));
  if (state.mode === "setup") return setupView();
  if (state.mode === "login") return loginView(state.account_source);
  if (state.mode === "signed_in") return signedIn(state);
  app.replaceChildren(h("p", { class: "error", text: state.error?.message || "The gateway didn't answer." }));
}

top.querySelector(".signout").addEventListener("click", async () => {
  leavePage();
  try { await api("logout", { method: "POST" }); } catch { /* already signed out */ }
  ctx.session = { csrf: null, username: null, source: null };
  location.hash = "";
  boot();
});

ctx.onSignedOut = () => { leavePage(); return boot(); };
window.addEventListener("hashchange", route);
boot();
