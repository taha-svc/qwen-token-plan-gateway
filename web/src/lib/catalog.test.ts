import { describe, expect, it } from "vitest";
import { fillExample } from "./catalog";

describe("fillExample", () => {
  it("fills the base, WebSocket and model placeholders everywhere", () => {
    const t = 'curl {base}/audio/speech -d \'{"model": "{model}"}\' # then {ws}/realtime, {base} again';
    expect(fillExample(t, "tts-1", "https://gw.example")).toBe(
      'curl https://gw.example/v1/audio/speech -d \'{"model": "tts-1"}\' # then wss://gw.example/v1/realtime, https://gw.example/v1 again',
    );
    expect(fillExample("{ws}", "m", "http://127.0.0.1:8790")).toBe("ws://127.0.0.1:8790/v1");
  });
});
