import { expect, expectProblem, test } from "./fixtures";

test("the UI loads with no console, page or CSP problems", async ({ page }) => {
  await page.goto("/admin");
  await expect(page.getByRole("heading", { name: "Sign in" })).toBeVisible();
  await expect(page).toHaveTitle(/Qwen Token Plan Gateway/);
});

test("the CSP guard sees an inline style the policy blocks", async ({ page }) => {
  await page.goto("/admin");
  expectProblem(page, /style-src|inline style/i);
  await page.evaluate(() => {
    const style = document.createElement("style");
    style.textContent = "body { color: red }";
    document.head.append(style);
  });
  await expect
    .poll(() => page.evaluate(() => window.__cspViolations ?? []))
    .toEqual([expect.stringContaining("style-src")]);
});
