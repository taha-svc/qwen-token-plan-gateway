import { expect, test } from "@playwright/test";
import { openTab, result, signIn } from "./helpers";

// The most expensive call, and a started job can't be cancelled: only with TPG_E2E_VIDEO=1.

test("a 2-second video runs to completion and plays", async ({ page }) => {
  test.setTimeout(900_000);
  await signIn(page);
  const panel = await openTab(page, "video");
  await panel.getByLabel("Length (seconds)").fill("2");
  await panel.getByLabel("Prompt").fill("A paper lantern drifting over a calm lake at dusk");
  await panel.getByRole("button", { name: "Generate video" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Generate" }).click();
  await expect(result(page).getByRole("status")).toContainText("done", { timeout: 840_000 });
  await expect(result(page).locator("video")).toHaveAttribute("src", /\/content$/);
});
