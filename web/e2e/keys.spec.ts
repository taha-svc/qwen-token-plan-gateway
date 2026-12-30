import { expect, test } from "./fixtures";
import { bearer, keyLabel } from "./v1";

test("create a key, use it, rename it, revoke it", async ({ signedIn: page, context }, testInfo) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  const name = `e2e ${testInfo.project.name}`;
  await page.goto("/admin#/keys");
  await expect(page.getByRole("heading", { name: "Client keys" })).toBeVisible();

  // The configuration key is listed, read-only.
  await expect(page.getByText(keyLabel(), { exact: true })).toBeVisible();

  await page.getByLabel("Name").fill(name);
  await page.getByRole("button", { name: "Create key" }).click();
  const field = page.getByLabel("New key");
  await expect(field).toHaveValue(/^tpg_[0-9a-f]{64}$/);
  const key = await field.inputValue();
  await page.getByRole("button", { name: "Copy" }).click();
  await expect(page.getByRole("button", { name: "Copied" })).toBeVisible();
  expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(key);

  expect((await page.request.get("/v1/models", { headers: bearer(key) })).status(), "works at once").toBe(
    200,
  );

  const row = page.getByRole("row", { name: new RegExp(keyLabel(key)) });
  await expect(row).toContainText(name);
  await expect(row).toContainText("active");
  await row.getByRole("button", { name: "Rename" }).click();
  await row.getByLabel("Key name").fill(`${name} renamed`);
  await row.getByRole("button", { name: "Save" }).click();
  await expect(row).toContainText(`${name} renamed`);

  await row.getByRole("button", { name: "Revoke" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Revoke" }).click();
  await expect(row).toContainText("revoked");
  await expect(row.getByRole("button", { name: "Revoke" })).toHaveCount(0);
  expect((await page.request.get("/v1/models", { headers: bearer(key) })).status(), "revoked").toBe(401);
});
