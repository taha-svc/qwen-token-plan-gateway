/** /v1 calls with a client key, as an outside OpenAI client would make them. */
import { createHash } from "node:crypto";
import type { APIRequestContext } from "@playwright/test";
import { E2E } from "./env";

export const bearer = (key = E2E.clientKey) => ({ Authorization: `Bearer ${key}` });

/** The label the gateway shows for a key: key-<first 8 hex of its SHA-256>. */
export const keyLabel = (key = E2E.clientKey) =>
  `key-${createHash("sha256").update(key).digest("hex").slice(0, 8)}`;

export async function speech(request: APIRequestContext, input: string, key = E2E.clientKey): Promise<void> {
  const res = await request.post("/v1/audio/speech", {
    headers: bearer(key),
    data: { model: "tts-1", voice: "alloy", input },
  });
  if (!res.ok()) throw new Error(`speech failed: ${res.status()} ${await res.text()}`);
}

/** Creates a video against the fake and polls it to completion (the fake finishes on the second poll). */
export async function finishedVideo(request: APIRequestContext, prompt: string): Promise<string> {
  const created = await request.post("/v1/videos", {
    headers: bearer(),
    data: { model: "sora-2", prompt, size: "1280x720", seconds: "4" },
  });
  if (!created.ok()) throw new Error(`video failed: ${created.status()} ${await created.text()}`);
  const { id } = (await created.json()) as { id: string };
  for (let i = 0; i < 10; i++) {
    const v = (await (await request.get(`/v1/videos/${id}`, { headers: bearer() })).json()) as {
      status: string;
    };
    if (v.status === "completed") {
      // Downloads it into the gateway's cache, as a client would.
      await request.get(`/v1/videos/${id}/content`, { headers: bearer() });
      return id;
    }
  }
  throw new Error(`video ${id} didn't complete`);
}
