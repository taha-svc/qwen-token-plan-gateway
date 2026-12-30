import { expect, test } from "./fixtures";
import { finishedVideo } from "./v1";

test("every video with its task id; download and delete", async ({ signedIn: page }, testInfo) => {
  const prompt = `e2e lantern ${testInfo.project.name}`;
  const id = await finishedVideo(page.request, prompt);
  await page.goto("/admin#/videos");
  const row = page.getByRole("row", { name: new RegExp(prompt) });
  await expect(row).toContainText("completed");
  await expect(row).toContainText("sora-2 → wan3.0-video");
  await expect(row).toContainText(/task|[0-9a-f-]{8,}/);

  const link = row.getByRole("link", { name: "Download" });
  const res = await page.request.get((await link.getAttribute("href")) ?? "");
  expect(res.headers()["content-type"]).toBe("video/mp4");

  await page.getByLabel("Status").selectOption({ label: "Failed" });
  await expect(page).toHaveURL(/status=failed/);
  await expect(page.getByRole("row", { name: new RegExp(prompt) })).toHaveCount(0);
  await page.getByLabel("Status").selectOption({ label: "All" });

  await page
    .getByRole("row", { name: new RegExp(prompt) })
    .getByRole("button", { name: "Delete" })
    .click();
  const dialog = page.getByRole("alertdialog");
  await expect(dialog).toContainText(id);
  await dialog.getByRole("button", { name: "Delete" }).click();
  await expect(page.getByRole("row", { name: new RegExp(prompt) })).toHaveCount(0);
});
