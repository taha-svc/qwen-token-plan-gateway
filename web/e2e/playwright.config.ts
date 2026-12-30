import { defineConfig } from "@playwright/test";
import { E2E } from "./env";

const desktop = { viewport: { width: 1280, height: 800 } };
const phone = { viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true };

export default defineConfig({
  testDir: ".",
  // e2e/live/ spends Token Plan credits and has its own config (npm run e2e:live).
  testIgnore: ["live/**"],
  globalSetup: "./global-setup.ts",
  fullyParallel: true,
  forbidOnly: !!process.env.CI,
  reporter: process.env.CI ? [["list"], ["html", { open: "never" }]] : "list",
  use: {
    baseURL: E2E.gatewayUrl,
    trace: "retain-on-failure",
    // A system Chromium when CHROMIUM is set (e.g. /usr/bin/chromium); Playwright's own otherwise.
    launchOptions: {
      ...(process.env.CHROMIUM ? { executablePath: process.env.CHROMIUM } : {}),
      // A fake microphone (a tone) for recording and voice, granted without a prompt.
      args: [
        "--use-fake-device-for-media-stream",
        "--use-fake-ui-for-media-stream",
        "--autoplay-policy=no-user-gesture-required",
      ],
    },
  },
  projects: [
    { name: "desktop-light", use: { ...desktop, colorScheme: "light" } },
    { name: "desktop-dark", use: { ...desktop, colorScheme: "dark" } },
    { name: "phone-light", use: { ...phone, colorScheme: "light" } },
    { name: "phone-dark", use: { ...phone, colorScheme: "dark" } },
  ],
  webServer: [
    { command: `${E2E.fakeBin} 127.0.0.1:${E2E.fakePort}`, port: E2E.fakePort, reuseExistingServer: false },
    {
      command: `node e2e/start-gateway.mjs ${E2E.gatewayBin} ${E2E.dataDir} '${JSON.stringify(
        E2E.gatewayEnv(E2E.gatewayPort, E2E.dataDir),
      )}'`,
      cwd: "..",
      url: `${E2E.gatewayUrl}/health`,
      reuseExistingServer: false,
    },
  ],
});
