import { expect, test } from "@playwright/test";
import { openTab, result, signIn } from "./helpers";

// One real request per tab through the OpenAI SDK; each costs a little Token Plan credit.

test.beforeEach(async ({ page }) => {
  await signIn(page);
});

test("chat streams a reply on Chat Completions", async ({ page }) => {
  await openTab(page, "chat");
  await page.getByRole("textbox", { name: "Message" }).fill("Reply with exactly: hello from the gateway");
  await page.getByRole("textbox", { name: "Message" }).press("Enter");
  const reply = page.locator('[data-role="assistant"]').last();
  await expect(reply).toContainText(/hello/i);
  await expect(page.getByRole("region", { name: "Activity" })).toContainText(/\d+ in · \d+ out/);
});

test("chat searches the web on Responses", async ({ page }) => {
  const panel = await openTab(page, "chat", "deepseek-v4.1-flash-1017");
  await panel.getByRole("radio", { name: "Responses" }).click();
  await panel.getByRole("switch", { name: "Web search" }).click();
  await panel.getByLabel("Max searches").fill("1");
  await page
    .getByRole("textbox", { name: "Message" })
    .fill("What is the latest stable version of the Rust compiler? One line.");
  await page.getByRole("textbox", { name: "Message" }).press("Enter");
  const activity = page.getByRole("region", { name: "Activity" });
  await expect(activity).toContainText("Searched:");
  await expect(page.locator('[data-role="assistant"]').last()).toContainText(/\d+\.\d+/);
});

test("speech plays, and transcription reads it back", async ({ page }) => {
  const panel = await openTab(page, "speech");
  await panel.getByLabel("Text").fill("The gateway is working.");
  await panel.getByRole("button", { name: "Synthesize" }).click();
  await expect(result(page).getByRole("status")).toContainText("done");
  const duration = await page
    .getByRole("region", { name: "Clip" })
    .locator("audio")
    .evaluate(
      (a: HTMLAudioElement) =>
        new Promise<number>((resolve) => {
          if (a.readyState >= 1) resolve(a.duration);
          a.addEventListener("loadedmetadata", () => resolve(a.duration));
        }),
    );
  expect(duration).toBeGreaterThan(0.5);

  await page.getByRole("link", { name: "Transcribe this clip" }).click();
  const transcription = page.getByRole("tabpanel");
  await transcription.getByRole("button", { name: "Transcribe" }).click();
  await expect(result(page)).toContainText(/gateway/i);
});

test("image generation returns a picture", async ({ page }) => {
  const panel = await openTab(page, "image");
  await panel.getByLabel("Prompt").fill("A small red paper lantern, flat illustration");
  await panel.getByRole("button", { name: "Generate" }).click();
  await expect(result(page).getByRole("status")).toContainText("1 image(s)", { timeout: 170_000 });
  const img = result(page).locator("figure img");
  await expect.poll(() => img.evaluate((i: HTMLImageElement) => i.naturalWidth)).toBeGreaterThan(256);
});

test("a decision answers the example questions", async ({ page }) => {
  const panel = await openTab(page, "decision");
  await panel.getByRole("button", { name: "Decide" }).click();
  await expect(result(page).getByRole("status")).toContainText("input tokens");
  await expect(result(page).getByRole("row")).toHaveCount(4);
  await expect(
    result(page).getByRole("row", { name: /team choice shipping|team choice billing/ }),
  ).toBeVisible();
});

test("a voice session answers a typed message", async ({ page }) => {
  const panel = await openTab(page, "realtime");
  await panel.getByRole("button", { name: "Start a voice conversation" }).click();
  await expect(panel.getByRole("status").filter({ hasText: /^Live · / })).toBeVisible();
  const conversation = page.getByRole("region", { name: "Conversation" });
  await conversation.getByLabel("Type a message").fill("Say the word ready, and nothing else.");
  await conversation.getByLabel("Type a message").press("Enter");
  await expect(conversation.locator('[data-role="assistant"]').last()).toContainText(/ready/i);
  await panel.getByRole("button", { name: "End" }).click();
  await expect(panel.getByRole("status")).toHaveText("Conversation ended.");
});
