import { createAdmin, freshGateway, setupToken } from "./admin";
import { E2E } from "./env";
import { expect, expectProblem, test } from "./fixtures";

test.describe("first-run setup", () => {
  test("needs the setup token and matching passwords, then signs in", async ({ page }) => {
    const gw = await freshGateway();
    // The wrong token is refused on purpose; the browser logs the 403.
    expectProblem(page, /Failed to load resource: .* 403/);
    try {
      await page.goto(`${gw.url}/admin`);
      await expect(page.getByRole("heading", { name: "Set up the admin account" })).toBeVisible();
      await expect(page).toHaveTitle("Qwen Token Plan Gateway");
      const fill = async (token: string, password: string, repeat: string) => {
        await page.getByLabel("Setup token").fill(token);
        await page.getByLabel("Username").fill("ops-admin");
        await page.getByLabel(/^Password/).fill(password);
        await page.getByLabel("Repeat password").fill(repeat);
        await page.getByRole("button", { name: "Create account" }).click();
      };
      await fill("not-the-token", "a-long-enough-password", "a-different-password");
      await expect(page.getByRole("alert")).toHaveText("The passwords don't match.");
      await fill("not-the-token", "a-long-enough-password", "a-long-enough-password");
      await expect(page.getByRole("alert")).toContainText(/setup token/i);
      await fill(setupToken(gw.dataDir, gw.port), "a-long-enough-password", "a-long-enough-password");
      await expect(page.getByRole("navigation", { name: "Sections" })).toBeVisible();
      await expect(page).toHaveURL(/#\/overview$/);
      await expect(page).toHaveTitle("Overview · Qwen Token Plan Gateway");
    } finally {
      // Leave for the shared gateway first: anything this page still loads would hit a stopped
      // gateway and log ERR_CONNECTION_REFUSED, failing the console guard at random. (Not
      // about:blank: it has no viewport tag, so a phone lays it out 980 px wide.)
      await page.goto("/admin");
      await expect(page.getByRole("heading", { name: "Sign in" })).toBeVisible();
      gw.stop();
    }
  });
});

test.describe("sign-in", () => {
  test("rejects a wrong password with the server's message, then signs in and out", async ({ page }) => {
    // Its own gateway: failed logins count towards the lockout.
    const gw = await freshGateway();
    // The wrong password is refused on purpose; the browser logs the 401.
    expectProblem(page, /Failed to load resource: .* 401/);
    try {
      await createAdmin(gw.url, setupToken(gw.dataDir, gw.port));
      await page.goto(`${gw.url}/admin`);
      await expect(page).toHaveTitle("Qwen Token Plan Gateway");
      await page.getByLabel("Username").fill(E2E.admin.username);
      await page.getByLabel("Password").fill("not-the-password");
      await page.getByRole("button", { name: "Sign in" }).click();
      await expect(page.getByRole("alert")).toContainText(/wrong|invalid|incorrect/i);
      await page.getByLabel("Password").fill(E2E.admin.password);
      await page.getByRole("button", { name: "Sign in" }).click();
      await expect(page.getByRole("navigation", { name: "Sections" })).toBeVisible();
      await page.getByRole("button", { name: "Sign out" }).click();
      await expect(page.getByRole("heading", { name: "Sign in" })).toBeVisible();
      await page.reload();
      await expect(page.getByRole("heading", { name: "Sign in" })).toBeVisible();
    } finally {
      // Leave for the shared gateway first: anything this page still loads would hit a stopped
      // gateway and log ERR_CONNECTION_REFUSED, failing the console guard at random. (Not
      // about:blank: it has no viewport tag, so a phone lays it out 980 px wide.)
      await page.goto("/admin");
      await expect(page.getByRole("heading", { name: "Sign in" })).toBeVisible();
      gw.stop();
    }
  });
});

test("an ended session goes back to sign-in", async ({ signedIn: page, context }) => {
  await page.goto("/admin#/keys");
  await expect(page.getByRole("navigation", { name: "Sections" })).toBeVisible();
  await context.clearCookies();
  await page.reload();
  await expect(page.getByRole("heading", { name: "Sign in" })).toBeVisible();
});

test("every section has its title and is reachable from the nav", async ({ signedIn: page }) => {
  await page.goto("/admin");
  await expect(page).toHaveURL(/#\/overview$/);
  const nav = page.getByRole("navigation", { name: "Sections" });
  for (const [label, hash] of [
    ["Models", "models"],
    ["Playground", "playground"],
    ["Keys", "keys"],
    ["Usage", "usage"],
    ["Videos", "videos"],
    ["Account", "account"],
    ["Overview", "overview"],
  ] as const) {
    await nav.getByRole("link", { name: label }).click();
    await expect(page).toHaveURL(new RegExp(`#/${hash}$`));
    await expect(page).toHaveTitle(`${label} · Qwen Token Plan Gateway`);
    await expect(nav.getByRole("link", { name: label })).toHaveAttribute("aria-current", "page");
  }
});

test("an unknown page falls back to the overview", async ({ signedIn: page }) => {
  await page.goto("/admin#/no-such-page");
  await expect(page).toHaveTitle("Overview · Qwen Token Plan Gateway");
});
