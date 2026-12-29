// Models page: every model the gateway serves, grouped by API, with what the API does, how to
// call it from curl and the OpenAI Python SDK, and what was used on it lately.

import { codeBlock, ctx, fmt, h, loadCatalog, page } from "./lib.js";

const base = () => `${location.origin}/v1`;
const wsBase = () => base().replace(/^http/, "ws");
const fill = (template, model) =>
  template.replaceAll("{base}", base()).replaceAll("{ws}", wsBase()).replaceAll("{model}", model);

export async function modelsView() {
  page("Models", "What each API does, which models serve it, and how to call it. Click a model to see its examples.");
  const data = await loadCatalog(true);
  if (data.catalog_error) {
    ctx.root.append(h("p", { class: "error", role: "alert",
      text: `Token Plan's model list couldn't be read (${data.catalog_error}); showing the gateway's aliases only.` }));
  }
  const nav = h("div", { class: "chips" },
    data.families.map((f) => h("a", { class: "chip", href: `#/models?api=${f.id}`, text: f.title })));
  ctx.root.append(nav);
  for (const family of data.families) ctx.root.append(familyCard(family, data.usage_days));
  const want = new URLSearchParams(location.hash.split("?")[1] || "").get("api");
  if (want) requestAnimationFrame(() => document.getElementById(`api-${want}`)?.scrollIntoView());
}

function familyCard(f, days) {
  const first = f.models.find((m) => m.in_plan) || f.models[0];
  let selected = first ? (first.aliases[0] || first.id) : "model-id";
  const examples = h("div");
  const renderExamples = () => {
    if (!f.examples) return examples.replaceChildren();
    examples.replaceChildren(
      h("h3", { text: `Call it (model ${selected})` }),
      codeBlock(fill(f.examples.curl, selected), "curl"),
      codeBlock(fill(f.examples.python, selected), "Python (openai SDK)"));
  };

  const rows = f.models.map((m) => {
    const pick = (name) => h("button", { type: "button", class: "link mono", text: name, onclick: () => {
      selected = name;
      renderExamples();
    } });
    return h("tr", {},
      h("td", {}, pick(m.id), m.in_plan ? null : h("span", { class: "badge warn", text: "not in your plan" })),
      h("td", {}, m.aliases.length ? m.aliases.map((a) => pick(a)) : h("span", { class: "muted", text: "—" })),
      h("td", { class: "muted", text: m.notes.join(" · ") || "—" }),
      h("td", { class: "actions" }, f.playground
        ? h("a", { class: "button", href: `#/playground?api=${f.id}&model=${encodeURIComponent(m.aliases[0] || m.id)}`, text: "Try" })
        : null));
  });

  const usage = f.usage
    ? h("div", { class: "usage-line" },
        h("span", { class: "metric-label", text: `Last ${days} days` }),
        h("strong", { text: `${fmt.number(f.usage.units)} ${f.usage.unit}` }),
        h("span", { class: "muted", text: `${fmt.number(f.usage.requests)} requests, all keys` }))
    : f.id === "chat" ? null : h("div", { class: "usage-line muted", text: "No usage recorded for this API." });

  renderExamples();
  return h("section", { class: "card", id: `api-${f.id}` },
    h("div", { class: "api-head" },
      h("h2", { text: f.title }),
      h("span", { class: "mono endpoint", text: `${f.method} ${f.endpoint}` })),
    h("p", { text: f.summary }),
    usage,
    f.notes.length ? h("ul", { class: "notes" }, f.notes.map((n) => h("li", { text: n }))) : null,
    f.models.length
      ? h("div", { class: "table-wrap" }, h("table", {},
          h("tr", {}, h("th", { text: "Model" }), h("th", { text: "Aliases" }), h("th", { text: "Limits" }), h("th", {})),
          rows))
      : h("p", { class: "muted", text: "No model on your plan serves this API." }),
    examples);
}
