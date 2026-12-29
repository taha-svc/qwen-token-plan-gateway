// Shoelace form controls shared by the playground tabs.

import { h } from "./lib.js";

export const VOICES = ["alloy", "ash", "ballad", "coral", "echo", "fable", "nova", "onyx", "sage", "shimmer", "verse", "marin", "cedar"];

export function modelOptions(family) {
  const options = [];
  for (const m of family.models) {
    for (const alias of m.aliases) options.push([alias, `${alias} → ${m.id}`]);
    options.push([m.id, m.in_plan ? m.id : `${m.id} (not in your plan)`]);
  }
  return options;
}

export function select(label, options, value, props = {}) {
  const picked = options.some(([v]) => v === value) ? value : options[0]?.[0];
  return h("sl-select", { label, value: picked, hoist: true, ...props },
    options.map(([v, text]) => h("sl-option", { value: v, text })));
}

export const modelSelect = (family, wanted) => select("Model", modelOptions(family), wanted);
export const input = (label, props = {}) => h("sl-input", { label, ...props });
export const textarea = (label, value, props = {}) => {
  const el = h("sl-textarea", { label, resize: "auto", ...props });
  el.value = value ?? "";
  return el;
};
export const toggle = (text, checked = false) => h("sl-switch", { checked, text });
export const runButton = (text) => h("sl-button", { variant: "primary", text });

export function panel(title, cost, ...content) {
  return h("div", { class: "card" }, h("h2", { text: title }), h("p", { class: "cost", text: cost }), ...content);
}
