// Starts the gateway for the browser tests on a fresh data directory (Playwright's webServer).
import { spawn } from "node:child_process";
import { mkdirSync, rmSync } from "node:fs";

const [bin, dataDir, envJson] = process.argv.slice(2);
rmSync(dataDir, { recursive: true, force: true });
mkdirSync(dataDir, { recursive: true });
const child = spawn(bin, [], { stdio: "inherit", env: { ...process.env, ...JSON.parse(envJson) } });
for (const signal of ["SIGINT", "SIGTERM"]) process.on(signal, () => child.kill(signal));
child.on("exit", (code) => process.exit(code ?? 1));
