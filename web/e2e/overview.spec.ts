import { E2E } from "./env";
import { expect, test } from "./fixtures";

test("shows the gateway's state, including live realtime sessions", async ({ signedIn: page }) => {
  await page.goto("/admin#/overview");
  const metric = (label: string) =>
    page.locator("[data-slot=card]", { has: page.getByText(label, { exact: true }) });
  await expect(metric("Token Plan catalog")).toContainText(/\d+ models/);
  await expect(metric("ffmpeg")).toContainText("available");
  await expect(metric("Client keys")).toContainText("from config");
  await expect(metric("Daily caps per key")).toContainText("videos");
  await expect(page.getByText(E2E.fakeUrl, { exact: true }).first()).toBeVisible();
  await expect(page.getByText("Upstream key from")).toBeVisible();

  // A realtime session opened by a client shows up while it is open.
  const ws = new WebSocket(`${E2E.gatewayUrl.replace("http", "ws")}/v1/realtime?model=gpt-realtime`, [
    "realtime",
    `openai-insecure-api-key.${E2E.clientKey}`,
  ]);
  await new Promise((resolve, reject) => {
    ws.onmessage = resolve;
    ws.onerror = reject;
  });
  try {
    await page.reload();
    await expect(metric("Realtime sessions")).toContainText(/config key since/);
  } finally {
    ws.close();
  }
});
