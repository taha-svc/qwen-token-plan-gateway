import type { Page } from "@playwright/test";
import { expect, expectProblem, test } from "./fixtures";

// The fake picks a reply from a marker in the message (tests/common/scripted_chat.rs).

async function openChat(page: Page, mode?: "responses") {
  await page.goto(`/admin#/playground?api=chat${mode ? `&mode=${mode}` : ""}`);
  await expect(page.getByRole("log", { name: "Conversation" })).toBeVisible();
}

async function say(page: Page, text: string) {
  await page.getByRole("textbox", { name: "Message" }).fill(text);
  await page.getByRole("textbox", { name: "Message" }).press("Enter");
}

const lastReply = (page: Page) => page.locator('[data-role="assistant"]').last();
const latestTurn = (page: Page) =>
  page.getByRole("region", { name: "Activity" }).getByRole("listitem").first();

async function requestOf(page: Page) {
  const turn = latestTurn(page);
  await turn.getByText(/^Request: POST/).click();
  return JSON.parse((await turn.locator("pre").first().textContent()) ?? "{}");
}

test("Chat Completions streams a reply and keeps the history for the next one", async ({
  signedIn: page,
}) => {
  await openChat(page);
  await say(page, "hi");
  await expect(lastReply(page)).toHaveText("Hello");
  await expect(latestTurn(page)).toContainText("Chat Completions");
  await expect(latestTurn(page)).toContainText("12 in · 5 out");

  await say(page, "[think] and again");
  await expect(lastReply(page)).toContainText("The answer is 42.");
  const sent = await requestOf(page);
  expect(sent.stream).toBe(true);
  expect(sent.messages).toEqual([
    { role: "user", content: "hi" },
    { role: "assistant", content: "Hello" },
    { role: "user", content: "[think] and again" },
  ]);
  await latestTurn(page).getByText("Raw response (last event when streaming)").click();
  await expect(latestTurn(page).locator("pre").nth(1)).toContainText("prompt_tokens");
});

test("separate reasoning shows collapsed above the answer, and is never sent back", async ({
  signedIn: page,
}) => {
  await openChat(page);
  await page.getByRole("switch", { name: "Stream" }).click();
  await say(page, "[think] what is it?");
  const reply = lastReply(page);
  await expect(reply).toContainText("The answer is 42.");
  const thinking = reply.locator("details");
  await expect(thinking.locator("summary")).toHaveText(/^Thought for /);
  await expect(thinking).not.toHaveAttribute("open", "");
  await thinking.locator("summary").click();
  await expect(thinking).toContainText("Let me work it out.");
  await expect(latestTurn(page)).toContainText(/thought .* \(19 chars\)/);

  await say(page, "next");
  const sent = await requestOf(page);
  expect(sent.stream).toBe(false);
  expect(JSON.stringify(sent.messages)).not.toContain("work it out");
});

test("an inline <think> block is split out of the answer, even across chunks", async ({ signedIn: page }) => {
  await openChat(page);
  await say(page, "[inline] go");
  const reply = lastReply(page);
  await expect(reply).toContainText("The answer is 42.");
  await expect(reply).not.toContainText("<think>");
  await reply.locator("summary").click();
  await expect(reply.locator("details")).toContainText("Pondering the question");
});

test("HTML in model output is shown as text; markdown still renders", async ({ signedIn: page }) => {
  await openChat(page);
  await say(page, "[html]");
  const reply = lastReply(page);
  await expect(reply).toContainText("<b>not bold</b>");
  await expect(reply).toContainText("<img src=x onerror=alert(1)>");
  await expect(reply.locator("img, b")).toHaveCount(0);
  await expect(reply.locator("strong")).toHaveText("bold");
});

test("Responses with web search: searches and sources in the activity, both stream modes", async ({
  signedIn: page,
}) => {
  await openChat(page, "responses");
  await expect(page.getByRole("radio", { name: "Responses" })).toHaveAttribute("aria-checked", "true");
  await page.getByRole("switch", { name: "Web search" }).click();
  await page.getByLabel("Max searches").fill("3");
  await say(page, "[think] search it");
  await expect(lastReply(page)).toContainText("The answer is 42.");
  await expect(lastReply(page).locator("summary")).toHaveText(/^Thought for /);
  const turn = latestTurn(page);
  await expect(turn).toContainText("Responses");
  await expect(turn).toContainText("Searched: fake search query");
  await expect(turn.getByRole("link", { name: "https://example.com/one" })).toHaveAttribute(
    "target",
    "_blank",
  );
  await expect(turn).toContainText("1 web search billed");
  const sent = await requestOf(page);
  expect(sent).toMatchObject({ tools: [{ type: "web_search" }], tool_choice: "required", max_tool_calls: 3 });

  await page.getByRole("switch", { name: "Stream" }).click();
  await say(page, "again");
  await expect(lastReply(page)).toHaveText("Hello");
  await expect(latestTurn(page)).toContainText("Searched: fake search query");
});

test("web search needs the Responses API", async ({ signedIn: page }) => {
  await openChat(page);
  await expect(page.getByRole("switch", { name: "Web search" })).toBeDisabled();
  await expect(page.getByText("Web search needs the Responses API.")).toBeVisible();
});

test("Stop ends a reply halfway and leaves it out of the history", async ({ signedIn: page }) => {
  await openChat(page);
  await say(page, "[slow]");
  await expect(lastReply(page)).toContainText("word word");
  await page.getByRole("button", { name: "Stop" }).click();
  await expect(lastReply(page)).toContainText("Stopped.");
  await expect(latestTurn(page)).toContainText("stopped");
  await expect(page.getByRole("button", { name: "Send" })).toBeVisible();

  await say(page, "hi");
  await expect(lastReply(page)).toHaveText("Hello");
  expect((await requestOf(page)).messages).toEqual([{ role: "user", content: "hi" }]);
});

test("New conversation stops a reply and clears everything", async ({ signedIn: page }) => {
  await openChat(page);
  await say(page, "hi");
  await expect(lastReply(page)).toHaveText("Hello");
  await say(page, "[slow]");
  await expect(lastReply(page)).toContainText("word");
  await page.getByRole("button", { name: "New conversation" }).click();
  await expect(page.locator("[data-role]")).toHaveCount(0);
  await expect(page.getByRole("region", { name: "Activity" }).getByRole("listitem")).toHaveCount(0);

  await say(page, "fresh");
  await expect(lastReply(page)).toHaveText("Hello");
  expect((await requestOf(page)).messages).toEqual([{ role: "user", content: "fresh" }]);
});

test("an upstream error shows in the reply and the activity", async ({ signedIn: page }) => {
  await openChat(page);
  expectProblem(page, /status of 400/);
  await page.route("**/admin/api/playground/chat/completions", (route) =>
    route.fulfill({
      status: 400,
      contentType: "application/json",
      body: JSON.stringify({ error: { message: "model is busy", code: "busy" } }),
    }),
  );
  await say(page, "hi");
  await expect(lastReply(page).getByRole("alert")).toContainText("model is busy");
  await expect(latestTurn(page).getByRole("alert")).toContainText("model is busy");
});
