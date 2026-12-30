import { describe, expect, it } from "vitest";
import { href, parseHash } from "./router";

describe("parseHash", () => {
  it("reads the page and its params", () => {
    const r = parseHash("#/playground?api=chat&model=qwen3.8-max");
    expect(r.page).toBe("playground");
    expect(r.params.get("api")).toBe("chat");
    expect(r.params.get("model")).toBe("qwen3.8-max");
  });

  it("treats an empty, root or unknown hash as the overview", () => {
    for (const h of ["", "#", "#/", "#/nope", "#/../keys"]) expect(parseHash(h).page, h).toBe("overview");
  });

  it("round-trips through href", () => {
    expect(parseHash(href("keys")).page).toBe("keys");
    expect(href("playground", { api: "image", model: "x y" })).toBe("#/playground?api=image&model=x+y");
  });
});
