import type { Page, WebSocket } from "@playwright/test";
import { expect, test } from "./fixtures";

// Chromium's fake microphone plays a tone; the fake realtime model answers a second of audio
// with the recorded spoken turn and a typed message with the recorded text reply.

declare global {
  interface Window {
    __micStreams?: MediaStream[];
  }
}

/** Records every microphone stream the page opens, to check they're released. */
async function trackMicrophones(page: Page) {
  await page.addInitScript(() => {
    // Installed once per document, however many times a test calls this: two wrappers would
    // record each stream twice.
    if (window.__micStreams) return;
    window.__micStreams = [];
    const original = navigator.mediaDevices.getUserMedia.bind(navigator.mediaDevices);
    navigator.mediaDevices.getUserMedia = async (constraints) => {
      const stream = await original(constraints);
      window.__micStreams?.push(stream);
      return stream;
    };
  });
}

const liveTracks = (page: Page) =>
  page.evaluate(
    () =>
      (window.__micStreams ?? []).flatMap((s) => s.getTracks()).filter((t) => t.readyState === "live").length,
  );

async function startVoice(page: Page, turns?: string): Promise<WebSocket> {
  await trackMicrophones(page);
  await page.goto("/admin#/playground?api=realtime");
  const panel = page.getByRole("tabpanel");
  if (turns) await panel.getByLabel("Turns").selectOption({ label: turns });
  const socket = page.waitForEvent("websocket", (ws) => ws.url().includes("/v1/realtime"));
  await panel.getByRole("button", { name: "Start a voice conversation" }).click();
  await expect(panel.getByRole("status").filter({ hasText: /^Live · / })).toBeVisible();
  return socket;
}

const conversation = (page: Page) => page.getByRole("region", { name: "Conversation" });
const line = (page: Page, role: string) => conversation(page).locator(`[data-role="${role}"]`);

test("a spoken turn appears in the transcript with the reply", async ({ signedIn: page }) => {
  const socket = await startVoice(page);
  expect(socket.url()).toMatch(/^ws:\/\/127\.0\.0\.1:\d+\/v1\/realtime\?model=/);
  await expect(line(page, "assistant").first()).toContainText("The weather in Paris is currently sunny");
  await expect(line(page, "user").first()).toContainText("What is the weather like in Paris");
  await conversation(page).getByText("Events").click();
  await expect(
    conversation(page)
      .getByText(/^→ input_audio_buffer\.append ×\d+/)
      .first(),
  ).toBeVisible();
  await expect(page.getByRole("tabpanel").getByRole("status")).toContainText(/\d+ tokens/);
});

test("a typed message gets a reply", async ({ signedIn: page }) => {
  await startVoice(page, "Push to talk");
  await conversation(page).getByLabel("Type a message").fill("Thanks!");
  await conversation(page).getByLabel("Type a message").press("Enter");
  await expect(line(page, "user").first()).toHaveText("YouThanks!");
  await expect(line(page, "assistant").first()).toContainText("Thank you very much.");
});

test("push to talk sends audio only while held, then asks for a reply", async ({ signedIn: page }) => {
  await startVoice(page, "Push to talk");
  const panel = page.getByRole("tabpanel");
  await conversation(page).getByText("Events").click();
  await page.waitForTimeout(600);
  await expect(conversation(page).getByText(/input_audio_buffer\.append/)).toHaveCount(0);
  await expect(panel.getByRole("meter", { name: "Microphone level" })).toHaveJSProperty("value", 0);

  const talk = panel.getByRole("button", { name: "Hold to talk" });
  await talk.hover();
  await page.mouse.down();
  // Chromium's fake microphone beeps about once a second, so the level comes and goes; the audio
  // events are the reliable sign that holding opened the microphone.
  await expect(
    conversation(page)
      .getByText(/^→ input_audio_buffer\.append/)
      .first(),
  ).toBeVisible();
  await page.waitForTimeout(1500);
  await page.mouse.up();
  await expect(conversation(page).getByText("→ input_audio_buffer.commit")).toBeVisible();
  await expect(conversation(page).getByText("→ response.create")).toBeVisible();
  await expect(line(page, "assistant").first()).not.toBeEmpty();
});

test("End and leaving the page close the socket and free the microphone", async ({ signedIn: page }) => {
  let socket = await startVoice(page);
  expect(await liveTracks(page)).toBe(1);
  await page.getByRole("tabpanel").getByRole("button", { name: "End" }).click();
  await expect(page.getByRole("tabpanel").getByRole("status")).toHaveText("Conversation ended.");
  await expect.poll(() => socket.isClosed()).toBe(true);
  expect(await liveTracks(page)).toBe(0);

  socket = await startVoice(page);
  expect(await liveTracks(page)).toBe(1);
  await page.getByRole("navigation", { name: "Sections" }).getByRole("link", { name: "Overview" }).click();
  await expect(page.getByRole("heading", { name: "Overview" })).toBeVisible();
  await expect.poll(() => socket.isClosed()).toBe(true);
  expect(await liveTracks(page)).toBe(0);
});
