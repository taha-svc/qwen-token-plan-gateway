import { createAdmin, setupToken } from "./admin";
import { E2E } from "./env";

/** The shared gateway gets its admin account once; specs sign in with it. */
export default async function globalSetup() {
  await createAdmin(E2E.gatewayUrl, setupToken(E2E.dataDir, E2E.gatewayPort));
}
