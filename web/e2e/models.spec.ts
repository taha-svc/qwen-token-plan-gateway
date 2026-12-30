import { E2E } from "./env";
import { expect, test } from "./fixtures";

test("the catalog by API with aliases, limits, examples and Try links", async ({
  signedIn: page,
  context,
}) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await page.goto("/admin#/models");
  const speech = page.locator("#api-speech");
  await expect(speech.getByRole("heading", { name: /Speech/ })).toBeVisible();
  await expect(speech).toContainText("POST /v1/audio/speech");
  const row = speech.getByRole("row", { name: /qwen-audio-3.0-tts-plus/ });
  await expect(row).toContainText("tts-1");

  // Examples use this gateway's URL and follow the picked model.
  await row.getByRole("button", { name: "tts-1", exact: true }).click();
  await expect(speech.getByRole("heading", { name: "Call it (model tts-1)" })).toBeVisible();
  const curl = speech.locator("pre").first();
  await expect(curl).toContainText(`${E2E.gatewayUrl}/v1/audio/speech`);
  await expect(curl).toContainText('"tts-1"');
  await speech.getByRole("button", { name: "Copy" }).first().click();
  expect(await page.evaluate(() => navigator.clipboard.readText())).toContain(
    `${E2E.gatewayUrl}/v1/audio/speech`,
  );

  // Realtime examples get the ws:// URL.
  await expect(page.locator("#api-realtime pre").first()).toContainText(
    `${E2E.gatewayUrl.replace("http", "ws")}/v1/realtime`,
  );

  // Video limits come from the gateway's per-model checks.
  await expect(page.locator("#api-video")).toContainText(/s\b|seconds/);

  // Try opens the playground on the model's first alias, the name clients call it by.
  const firstAlias = await row.getByRole("cell").nth(1).getByRole("button").first().textContent();
  await row.getByRole("link", { name: "Try" }).click();
  await expect(page).toHaveURL(new RegExp(`#/playground\\?api=speech&model=${firstAlias}$`));
});

test("the API chips jump to a family", async ({ signedIn: page }) => {
  await page.goto("/admin#/models");
  await page
    .getByRole("navigation", { name: "APIs" })
    .getByRole("link", { name: /Images/ })
    .click();
  await expect(page).toHaveURL(/#\/models\?api=image/);
  await expect(page.locator("#api-image")).toBeInViewport();
});
