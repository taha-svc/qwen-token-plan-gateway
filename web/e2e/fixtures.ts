/**
 * The page every spec uses. It fails the test on console errors, uncaught page errors, Content
 * Security Policy violations and horizontal overflow, so each spec checks those for free.
 */
import { test as base, expect, type Page } from "@playwright/test";
import { E2E } from "./env";

declare global {
  interface Window {
    __cspViolations?: string[];
  }
}

/** Problems a test provokes on purpose, by page; the guard ignores matching messages. */
const expected = new WeakMap<Page, RegExp[]>();

/** Lets one test provoke a problem on purpose (e.g. to prove the guard sees it). */
export function expectProblem(page: Page, pattern: RegExp): void {
  expected.set(page, [...(expected.get(page) ?? []), pattern]);
}

export const test = base.extend<{ signedIn: Page }>({
  page: async ({ page }, use) => {
    const problems: string[] = [];
    page.on("console", (m) => {
      if (m.type() === "error") problems.push(`console error: ${m.text()}`);
    });
    page.on("pageerror", (e) => problems.push(`page error: ${e.message}`));
    // Injected by the browser driver, so the CSP doesn't block the listener itself.
    await page.addInitScript(() => {
      window.__cspViolations = [];
      document.addEventListener("securitypolicyviolation", (e) => {
        window.__cspViolations?.push(`${e.violatedDirective} blocked ${e.blockedURI || "inline"}`);
      });
    });
    await use(page);
    if (page.isClosed()) return;
    const csp = await page.evaluate(() => window.__cspViolations ?? []).catch(() => []);
    // Against the configured viewport, not window.innerWidth: an emulated phone widens its
    // layout viewport to fit content that overflows, which would hide exactly this problem.
    const width = page.viewportSize()?.width ?? 0;
    const overflow = await page
      .evaluate((w) => document.documentElement.scrollWidth - w, width)
      .catch(() => 0);
    const allowed = expected.get(page) ?? [];
    const unexpected = [...problems, ...csp.map((v) => `CSP violation: ${v}`)].filter(
      (p) => !allowed.some((re) => re.test(p)),
    );
    expect(unexpected, "console, page and CSP problems").toEqual([]);
    expect(overflow, "horizontal overflow in px").toBeLessThanOrEqual(1);
  },

  /** A page signed in as the shared admin account. */
  signedIn: async ({ page }, use) => {
    const res = await page.request.post("/admin/api/login", { data: E2E.admin });
    expect(res.status(), await res.text()).toBe(200);
    await use(page);
  },
});

export { expect };
