import { expect, test } from "./fixtures";

test("cancelling the confirmation sends nothing; confirming runs the job to the video", async ({
  signedIn: page,
}) => {
  const created: string[] = [];
  page.on("request", (r) => {
    if (r.method() === "POST" && r.url().endsWith("/admin/api/playground/videos")) created.push(r.url());
  });
  await page.goto("/admin#/playground?api=video");
  await page.getByRole("tabpanel").getByLabel("Length (seconds)").fill("5");
  await page.getByRole("button", { name: "Generate video" }).click();
  const dialog = page.getByRole("alertdialog");
  await expect(dialog).toContainText("Generate a 5-second 854x480 video?");
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await expect(dialog).toBeHidden();
  await page.waitForTimeout(300);
  expect(created).toEqual([]);

  await page.getByRole("button", { name: "Generate video" }).click();
  await dialog.getByRole("button", { name: "Generate" }).click();
  await expect(
    page.getByRole("status").filter({ hasText: /video_[0-9a-f]+: (queued|in progress)/ }),
  ).toBeVisible();
  const result = page.getByRole("region", { name: "Result" });
  await expect(result.getByRole("status")).toContainText("done", { timeout: 20_000 });
  expect(created).toHaveLength(1);
  const video = result.locator("video");
  const src = await video.getAttribute("src");
  expect(src).toMatch(/^\/admin\/api\/playground\/videos\/video_[0-9a-f]+\/content$/);
  const content = await page.request.get(src ?? "");
  expect(content.status()).toBe(200);
  expect(content.headers()["content-type"]).toBe("video/mp4");
  await expect(result.getByRole("link", { name: "Download" })).toHaveAttribute("download", /\.mp4$/);

  // It shows on the Videos page too, under the playground's label.
  await page.goto("/admin#/videos");
  await expect(page.getByRole("row", { name: /Admin playground/ }).first()).toBeVisible();
});
