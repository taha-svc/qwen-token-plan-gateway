import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { allowed, runtimePackages } from "./licenses.mjs";

describe("allowed", () => {
  it("accepts permissive licences and OR expressions with one", () => {
    for (const ok of ["MIT", "ISC", "Apache-2.0", "(MIT OR Apache-2.0)", "MIT OR GPL-3.0", "MIT AND ISC"]) {
      expect(allowed(ok), ok).toBe(true);
    }
  });

  it("refuses copyleft, unknown, missing and unparsed expressions", () => {
    for (const bad of [
      "GPL-3.0",
      "MIT AND GPL-2.0",
      "UNLICENSED",
      "",
      undefined,
      "(MIT OR (GPL-3.0))",
      "GPL-2.0 WITH Classpath-exception-2.0",
    ]) {
      expect(allowed(bad), String(bad)).toBe(false);
    }
  });
});

describe("runtimePackages", () => {
  it("lists runtime packages with their licence text and leaves dev-only ones out", () => {
    const root = mkdtempSync(join(tmpdir(), "licenses-"));
    const pkg = (name, license, text) => {
      const dir = join(root, "node_modules", name);
      mkdirSync(dir, { recursive: true });
      writeFileSync(join(dir, "package.json"), JSON.stringify({ name, version: "1.0.0", license }));
      if (text) writeFileSync(join(dir, "LICENSE"), text);
    };
    pkg("good", "MIT", "MIT licence text");
    pkg("copyleft", "GPL-3.0");
    pkg("tool", "GPL-3.0");
    writeFileSync(
      join(root, "package-lock.json"),
      JSON.stringify({
        packages: {
          "": { name: "app" },
          "node_modules/good": {},
          "node_modules/copyleft": {},
          "node_modules/tool": { dev: true },
        },
      }),
    );
    const found = runtimePackages(root);
    expect(found.map((p) => p.name)).toEqual(["copyleft", "good"]);
    expect(found.find((p) => p.name === "good")?.text).toBe("MIT licence text");
    expect(found.filter((p) => !allowed(p.license)).map((p) => p.name)).toEqual(["copyleft"]);
  });
});
