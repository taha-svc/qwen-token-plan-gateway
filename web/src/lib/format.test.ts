import { describe, expect, it } from "vitest";
import { bytes, duration, utcDay } from "./format";

describe("format", () => {
  it("picks a binary unit and keeps one decimal above bytes", () => {
    expect(bytes(0)).toBe("0 B");
    expect(bytes(1023)).toBe("1023 B");
    expect(bytes(1536)).toBe("1.5 KB");
    expect(bytes(5 * 1024 ** 4 * 2048)).toBe("10240.0 TB");
  });

  it("switches from milliseconds to seconds at one second", () => {
    expect(duration(449.6)).toBe("450 ms");
    expect(duration(1234)).toBe("1.2 s");
  });

  it("reports the UTC day whatever the local time zone", () => {
    expect(utcDay(1798502400)).toBe("2026-12-29");
  });
});
