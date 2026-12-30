import { createAdmin, freshGateway, setupToken } from "./admin";
import { E2E } from "./env";
import { expect, test } from "./fixtures";

test("changing the password signs out other sessions", async ({ page, browser }) => {
  // Its own gateway, so the shared admin password never changes under other specs.
  const gw = await freshGateway();
  try {
    await createAdmin(gw.url, setupToken(gw.dataDir, gw.port));
    const other = await browser.newContext();
    await other.request.post(`${gw.url}/admin/api/login`, { data: E2E.admin });
    expect((await other.request.get(`${gw.url}/admin/api/overview`)).status()).toBe(200);

    await page.request.post(`${gw.url}/admin/api/login`, { data: E2E.admin });
    await page.goto(`${gw.url}/admin#/account`);
    await expect(page.getByRole("heading", { name: E2E.admin.username })).toBeVisible();
    await page.getByLabel("Current password").fill(E2E.admin.password);
    await page.getByLabel(/^New password/).fill("a-brand-new-password-2");
    await page.getByRole("button", { name: "Change password" }).click();
    await expect(page.getByRole("status")).toHaveText("Password changed. Other sessions were signed out.");

    expect((await other.request.get(`${gw.url}/admin/api/overview`)).status(), "other session").toBe(401);
    expect((await page.request.get(`${gw.url}/admin/api/overview`)).status(), "this session").toBe(200);
    const fresh = await browser.newContext();
    const login = await fresh.request.post(`${gw.url}/admin/api/login`, {
      data: { username: E2E.admin.username, password: "a-brand-new-password-2" },
    });
    expect(login.status()).toBe(200);
    await other.close();
    await fresh.close();
  } finally {
    gw.stop();
  }
});
