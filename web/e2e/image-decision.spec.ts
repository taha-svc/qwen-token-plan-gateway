import { expect, expectProblem, test } from "./fixtures";

for (const [format, count] of [
  ["png", 1],
  ["jpeg", 2],
  ["webp", 1],
] as const) {
  test(`generates ${count} ${format} image(s)`, async ({ signedIn: page }) => {
    await page.goto("/admin#/playground?api=image");
    await page.getByRole("tabpanel").getByLabel("Size").selectOption("1536x1024");
    await page.getByRole("tabpanel").getByLabel("Format").selectOption(format);
    await page.getByRole("tabpanel").getByLabel("Images").fill(String(count));
    await page.getByRole("button", { name: "Generate" }).click();
    const result = page.getByRole("region", { name: "Result" });
    await expect(result.getByRole("status")).toContainText(`${count} image(s)`);
    const images = result.locator("figure img");
    await expect(images).toHaveCount(count);
    for (const img of await images.all()) {
      await expect
        .poll(() => img.evaluate((i: HTMLImageElement) => i.complete && i.naturalWidth))
        .toBeGreaterThan(0);
    }
    const download = page.waitForEvent("download");
    await result.getByRole("link", { name: "Download" }).first().click();
    expect((await download).suggestedFilename()).toMatch(/^image-1\./);
    await result.getByText("Request: POST /v1/images/generations").click();
    await expect(result.locator("pre").first()).toContainText('"size": "1536x1024"');
    await result.getByText("Raw response").click();
    await expect(result.locator("pre").nth(1)).toContainText("base64 characters>");
  });
}

test("a decision with the example questions answers each type", async ({ signedIn: page }) => {
  await page.goto("/admin#/playground?api=decision");
  await page.getByRole("button", { name: "Decide" }).click();
  const result = page.getByRole("region", { name: "Result" });
  await expect(result.getByRole("status")).toContainText("input tokens");
  await expect(result.getByRole("row", { name: /damaged predicate .*% likely/ })).toBeVisible();
  await expect(result.getByRole("row", { name: /team choice .*confidence/ })).toBeVisible();
  await expect(result.getByRole("row", { name: /urgency score .* of 2/ })).toBeVisible();
});

test("invalid questions JSON is refused before sending", async ({ signedIn: page }) => {
  await page.goto("/admin#/playground?api=decision");
  await page.getByRole("tabpanel").getByLabel("Questions (JSON, OpenAI Decisions format)").fill("[{");
  await page.getByRole("button", { name: "Decide" }).click();
  await expect(page.getByRole("region", { name: "Result" }).getByRole("alert")).toContainText(
    "Questions aren't valid JSON",
  );
});

test("an upstream refusal shows its message", async ({ signedIn: page }) => {
  expectProblem(page, /status of 404/);
  await page.goto("/admin#/playground?api=decision");
  await page
    .getByLabel("Model")
    .selectOption({ label: "decision-model (not in your plan)" })
    .catch(() => {});
  await page.route("**/admin/api/playground/decisions", (route) =>
    route.fulfill({
      status: 404,
      contentType: "application/json",
      body: JSON.stringify({ error: { message: "Model not exist.", code: "model_not_found" } }),
    }),
  );
  await page.getByRole("button", { name: "Decide" }).click();
  const result = page.getByRole("region", { name: "Result" });
  await expect(result.getByRole("alert")).toContainText("Model not exist.");
  await result.getByText("Raw response").click();
  await expect(result.locator("pre").nth(1)).toContainText("model_not_found");
});
