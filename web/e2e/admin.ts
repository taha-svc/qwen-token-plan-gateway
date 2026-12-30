/** Talking to the gateway outside the browser: setup tokens, the admin account, fresh gateways. */
import { execFileSync, spawn } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { E2E } from "./env";

/** A one-time setup token from the gateway's own CLI (works while the server runs). */
export function setupToken(dataDir: string, port: number): string {
  const out = execFileSync(E2E.gatewayBin, ["setup-token"], {
    env: { ...process.env, ...E2E.gatewayEnv(port, dataDir) },
    encoding: "utf8",
  });
  const token = out.match(/\b[0-9a-f]{32,}\b/)?.[0];
  if (!token) throw new Error(`no setup token in: ${out}`);
  return token;
}

/** Creates the admin account through the API (as the setup page would). */
export async function createAdmin(baseUrl: string, token: string): Promise<void> {
  const res = await fetch(`${baseUrl}/admin/api/setup`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ setup_token: token, ...E2E.admin }),
  });
  if (!res.ok) throw new Error(`setup failed: ${res.status} ${await res.text()}`);
}

function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const server = createServer();
    server.unref();
    server.on("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const address = server.address();
      server.close(() => (typeof address === "object" && address ? resolve(address.port) : reject()));
    });
  });
}

/** A gateway of its own on a fresh data directory, for tests that need first-run state. */
export async function freshGateway(): Promise<{
  url: string;
  dataDir: string;
  port: number;
  stop: () => void;
}> {
  const port = await freePort();
  const dataDir = mkdtempSync(join(tmpdir(), "tpg-e2e-"));
  const child = spawn(E2E.gatewayBin, [], {
    env: { ...process.env, ...E2E.gatewayEnv(port, dataDir) },
    stdio: "ignore",
  });
  const url = `http://127.0.0.1:${port}`;
  for (let i = 0; i < 100; i++) {
    if (
      await fetch(`${url}/health`).then(
        (r) => r.ok,
        () => false,
      )
    )
      break;
    await new Promise((r) => setTimeout(r, 100));
  }
  return {
    url,
    dataDir,
    port,
    stop: () => {
      child.kill();
      rmSync(dataDir, { recursive: true, force: true });
    },
  };
}
