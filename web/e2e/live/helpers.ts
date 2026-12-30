import type { Page } from "@playwright/test";
import { expect } from "@playwright/test";
import { E2E } from "../env";

export async function signIn(page: Page) {
  await page.goto("/admin");
  await page.getByLabel("Username").fill(E2E.admin.username);
  await page.getByLabel("Password").fill(E2E.admin.password);
  await page.getByRole("button", { name: "Sign in" }).click();
  await expect(page.getByRole("navigation", { name: "Sections" })).toBeVisible();
}

/** Opens a playground tab and picks the first model on the plan (the catalog lists others too). */
export async function openTab(page: Page, api: string, prefer?: string) {
  await page.goto(`/admin#/playground?api=${api}`);
  const panel = page.getByRole("tabpanel");
  const model = panel.getByLabel("Model");
  await expect(model).toBeVisible();
  const options = await model
    .locator("option")
    .evaluateAll((os) =>
      (os as HTMLOptionElement[]).map((o) => ({ value: o.value, text: o.textContent ?? "" })),
    );
  const onPlan = options.filter((o) => !o.text.includes("not in your plan"));
  const pick = onPlan.find((o) => o.value === prefer) ?? onPlan[0];
  if (!pick) throw new Error(`no model on the plan serves ${api}`);
  await model.selectOption(pick.value);
  return panel;
}

export const result = (page: Page) => page.getByRole("region", { name: "Result" });
