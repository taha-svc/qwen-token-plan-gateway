import { expect, test } from "./fixtures";
import { keyLabel, speech } from "./v1";

test("a client's speech shows under totals and by day, for every period", async ({ signedIn: page }) => {
  await speech(page.request, "Usage counts this.");
  await page.goto("/admin#/usage");
  const totals = page.locator("[data-slot=card]", { has: page.getByRole("heading", { name: "Totals" }) });
  const row = totals.getByRole("row", { name: /Speech \(characters\)/ }).filter({ hasText: keyLabel() });
  await expect(row).toBeVisible();
  await expect(row.locator("[role=presentation]")).toBeVisible();
  const byDay = page.locator("[data-slot=card]", { has: page.getByRole("heading", { name: "By day" }) });
  await expect(byDay.getByRole("row", { name: /Speech \(characters\)/ }).first()).toContainText(
    new Date().toISOString().slice(0, 10),
  );

  for (const period of ["Last 7 days", "Last 90 days", "Last 30 days"]) {
    await page.getByLabel("Period").selectOption({ label: period });
    await expect(page).toHaveURL(new RegExp(`days=${period.match(/\d+/)?.[0]}`));
    await expect(totals.getByRole("row", { name: /Speech \(characters\)/ }).first()).toBeVisible();
  }
});
