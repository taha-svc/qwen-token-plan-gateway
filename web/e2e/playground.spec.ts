import { expect, test } from "./fixtures";

test("deep links pick the tab; switching tabs keeps the address in step", async ({ signedIn: page }) => {
  await page.goto("/admin#/playground?api=speech&model=tts-1");
  const tabs = page.getByRole("tablist", { name: "APIs" });
  await expect(tabs.getByRole("tab", { name: "Speech" })).toHaveAttribute("aria-selected", "true");

  await tabs.getByRole("tab", { name: "Decision" }).click();
  await expect(page).toHaveURL(/#\/playground\?api=decision$/);
  await expect(tabs.getByRole("tab", { name: "Decision" })).toHaveAttribute("aria-selected", "true");

  // An unknown api opens Chat.
  await page.goto("/admin#/playground?api=nonsense");
  await expect(tabs.getByRole("tab", { name: "Chat" })).toHaveAttribute("aria-selected", "true");
});

test("the SDK loads only with the playground", async ({ signedIn: page }) => {
  const scripts: string[] = [];
  page.on("request", (r) => {
    if (r.resourceType() === "script") scripts.push(new URL(r.url()).pathname);
  });
  for (const p of ["overview", "models", "keys", "usage", "videos", "account"]) {
    await page.goto(`/admin#/${p}`);
    await expect(page.getByRole("main")).toBeVisible();
  }
  await page.waitForLoadState("networkidle");
  expect(scripts.filter((s) => /Playground-/.test(s))).toEqual([]);

  await page.goto("/admin#/playground");
  await expect(page.getByRole("tablist", { name: "APIs" })).toBeVisible();
  expect(scripts.some((s) => /Playground-/.test(s))).toBe(true);
});
