/** Where the browser tests find the gateway, the fake Token Plan and their credentials. */
import { fileURLToPath } from "node:url";

const repo = fileURLToPath(new URL("../../", import.meta.url));
const target = process.env.CARGO_TARGET_DIR ?? `${repo}target`;

export const E2E = {
  gatewayPort: Number(process.env.TPG_E2E_PORT ?? 18793),
  fakePort: Number(process.env.TPG_E2E_FAKE_PORT ?? 18794),
  /** A debug build: same behaviour as release, and rebuilds in seconds. */
  gatewayBin: process.env.TPG_E2E_BIN ?? `${target}/debug/qwen-token-plan-gateway`,
  fakeBin: `${target}/debug/examples/fake_token_plan`,
  /** Rebuilt from scratch on every run (see start-gateway.mjs). */
  dataDir: fileURLToPath(new URL("../.e2e/data", import.meta.url)),
  upstreamKey: "sk-sp-test-upstream-key",
  clientKey: "e2e-client-key-0123456789",
  admin: { username: "admin", password: "e2e-admin-password-1" },
  get gatewayUrl() {
    return `http://127.0.0.1:${this.gatewayPort}`;
  },
  get fakeUrl() {
    return `http://127.0.0.1:${this.fakePort}`;
  },
  /** The gateway's environment, shared by the main gateway and the fresh ones tests start. */
  gatewayEnv(port: number, dataDir: string): Record<string, string> {
    return {
      TPG_LISTEN: `127.0.0.1:${port}`,
      TPG_DATA_DIR: dataDir,
      TPG_UPSTREAM_BASE_URL: this.fakeUrl,
      TPG_UPSTREAM_API_KEY: this.upstreamKey,
      TPG_API_KEYS: this.clientKey,
      TPG_RESULT_HOSTS: "127.0.0.1",
      // Plain http on 127.0.0.1 in tests; production keeps Secure cookies.
      TPG_ADMIN_SECURE_COOKIE: "false",
      RUST_LOG: "warn",
    };
  },
};
