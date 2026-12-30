/**
 * The live suite: every playground tab makes one real request through the SDK, against a gateway
 * on the real Token Plan. It spends credits, so it runs only by hand:
 *
 *   TPG_UPSTREAM_API_KEY=sk-sp-... npm run e2e:live              # everything but video
 *   TPG_UPSTREAM_API_KEY=sk-sp-... TPG_E2E_VIDEO=1 npm run e2e:live   # plus one 2-second video
 *
 * One project (desktop, light) and one worker: the point is Token Plan's answers, not layouts,
 * and parallel calls would only spend more.
 */
import { defineConfig } from "@playwright/test";
import { E2E } from "../env";

if (!process.env.TPG_UPSTREAM_API_KEY)
  throw new Error("The live suite needs TPG_UPSTREAM_API_KEY (a Token Plan key).");

const port = Number(process.env.TPG_E2E_LIVE_PORT ?? 18795);
const dataDir = new URL("../../.e2e/live-data", import.meta.url).pathname;
// The fake's base URL, result host and placeholder key are dropped, so the gateway uses the real
// Token Plan and the key from TPG_UPSTREAM_API_KEY in the environment.
const {
  TPG_UPSTREAM_BASE_URL: _fake,
  TPG_RESULT_HOSTS: _fakeHosts,
  TPG_UPSTREAM_API_KEY: _fakeKey,
  ...env
} = E2E.gatewayEnv(port, dataDir);

export default defineConfig({
  testDir: ".",
  testMatch: process.env.TPG_E2E_VIDEO === "1" ? ["*.live.ts", "video.live-billed.ts"] : ["*.live.ts"],
  workers: 1,
  timeout: 180_000,
  expect: { timeout: 90_000 },
  reporter: "list",
  use: {
    baseURL: `http://127.0.0.1:${port}`,
    viewport: { width: 1280, height: 900 },
    colorScheme: "light",
    trace: "retain-on-failure",
    launchOptions: {
      ...(process.env.CHROMIUM ? { executablePath: process.env.CHROMIUM } : {}),
      args: [
        "--use-fake-device-for-media-stream",
        "--use-fake-ui-for-media-stream",
        "--autoplay-policy=no-user-gesture-required",
      ],
    },
  },
  webServer: {
    // The real Token Plan and its result hosts: the gateway's defaults.
    // The upstream key travels in the environment (inherited from this process), not on the
    // command line, where any local user could read it.
    command: `node e2e/start-gateway.mjs ${E2E.gatewayBin} ${dataDir} '${JSON.stringify({ ...env, TPG_ADMIN_USERNAME: E2E.admin.username, TPG_ADMIN_PASSWORD: E2E.admin.password })}'`,
    cwd: "../..",
    url: `http://127.0.0.1:${port}/health`,
    reuseExistingServer: false,
  },
});
