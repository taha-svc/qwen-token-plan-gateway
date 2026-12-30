import { describe, expect, it } from "vitest";
import { realtimeBaseURL } from "./openai";

describe("realtimeBaseURL", () => {
  it("keeps plain http as ws: and https as wss:", () => {
    expect(realtimeBaseURL("http://127.0.0.1:8790")).toBe("ws://127.0.0.1:8790/v1");
    expect(realtimeBaseURL("https://gw.example")).toBe("wss://gw.example/v1");
  });
});
