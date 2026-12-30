#!/usr/bin/env node
// Writes dist/licenses.txt for every runtime dependency (from package-lock.json, dev-only packages
// excluded) and fails the build if any licence isn't on the project's allowlist.
import { existsSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

/** SPDX identifiers the project accepts (permissive only). */
const ALLOWED = new Set(["MIT", "Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "ISC", "0BSD"]);

/**
 * Whether an SPDX expression is acceptable: an `OR` needs one acceptable side, an `AND` needs
 * both. Parentheses and `WITH` exceptions are not used by our dependencies; an expression with
 * them is refused rather than guessed at.
 */
export function allowed(expression) {
  if (typeof expression !== "string" || !expression.trim()) return false;
  const text = expression.trim().replace(/^\((.*)\)$/, "$1");
  if (/[()]|\bWITH\b/.test(text)) return false;
  return text.split(/\s+OR\s+/).some((alt) => alt.split(/\s+AND\s+/).every((id) => ALLOWED.has(id.trim())));
}

/** The runtime packages of the project at `root`: name, version, licence and licence text. */
export function runtimePackages(root) {
  const lock = JSON.parse(readFileSync(join(root, "package-lock.json"), "utf8"));
  const packages = [];
  for (const [path, entry] of Object.entries(lock.packages ?? {})) {
    if (!path || entry.dev) continue;
    const dir = join(root, path);
    const manifest = JSON.parse(readFileSync(join(dir, "package.json"), "utf8"));
    const license =
      typeof manifest.license === "string" ? manifest.license : (manifest.license?.type ?? entry.license);
    const file = existsSync(dir) && readdirSync(dir).find((f) => /^(licen[cs]e|copying)(\.|$)/i.test(f));
    packages.push({
      name: manifest.name ?? path.replace(/^.*node_modules\//, ""),
      version: manifest.version,
      license,
      text: file ? readFileSync(join(dir, file), "utf8").trim() : "",
    });
  }
  return packages.sort((a, b) => a.name.localeCompare(b.name));
}

function main() {
  const root = fileURLToPath(new URL("..", import.meta.url));
  const packages = runtimePackages(root);
  const refused = packages.filter((p) => !allowed(p.license));
  if (refused.length) {
    for (const p of refused)
      console.error(`licence not allowed: ${p.name}@${p.version} (${p.license ?? "none"})`);
    process.exit(1);
  }
  const body = packages.map(
    (p) => `==== ${p.name} ${p.version} (${p.license})\n\n${p.text || "(no licence file)"}\n`,
  );
  writeFileSync(
    join(root, "dist", "licenses.txt"),
    `Third-party software in the Qwen Token Plan Gateway admin UI.\n\n${body.join("\n")}`,
  );
  console.log(`licenses.txt: ${packages.length} runtime packages, all with allowed licences`);
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) main();
