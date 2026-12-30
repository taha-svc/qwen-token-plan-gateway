/**
 * The official OpenAI SDK, pointed at this gateway for the playground.
 *
 * The playground calls /admin/api/playground/<v1 path>, which runs the real /v1 handlers under
 * the admin session. The SDK insists on an API key and always sends it as `Authorization`; the
 * route forwards only content-type, accept and content-length, so the placeholder goes nowhere
 * (pinned by admin_e2e's the_playground_ignores_the_sdks_authorization_and_stainless_headers).
 */
import OpenAI from "openai";
import { OpenAIRealtimeWebSocket } from "openai/realtime/websocket";
import { sessionFetch } from "@/lib/api";

/**
 * The session's fetch (cookie, CSRF header, sign-out when the session is gone) as the SDK wants
 * it. why `Response`: without it, the SDK probes multipart support by fetching `data:,`, which
 * the admin CSP (`connect-src 'self'`) blocks; with it, the SDK uses the constructor directly.
 */
const sessionFetchForSdk = Object.assign(
  (input: RequestInfo | URL, init?: RequestInit) => sessionFetch(input, init),
  {
    Response,
  },
);

export function playgroundClient(): OpenAI {
  return new OpenAI({
    baseURL: `${location.origin}/admin/api/playground`,
    apiKey: "admin-session",
    dangerouslyAllowBrowser: true,
    // Billed calls (a video above all) must never be retried behind the user's back.
    maxRetries: 0,
    fetch: sessionFetchForSdk,
  });
}

/** The gateway's realtime endpoint for a browser: ws: on plain http (localhost), else wss:. */
export function realtimeBaseURL(origin = location.origin): string {
  return `${origin.replace(/^http/, "ws")}/v1`;
}

/**
 * Opens a realtime session the way a browser app would: mint a one-use `ek_` secret through the
 * session, then connect to /v1/realtime with it.
 *
 * why the ws: base URL: the SDK turns an http(s) base into wss: and only allows ws: when the base
 * URL itself says ws:, so a gateway on plain http://127.0.0.1 needs it spelled out.
 */
export async function openRealtime(
  client: OpenAI,
  session: OpenAI.Realtime.ClientSecretCreateParams["session"] & { model: string },
): Promise<OpenAIRealtimeWebSocket> {
  const secret = await client.realtime.clientSecrets.create({ session });
  const direct = new OpenAI({
    apiKey: secret.value,
    baseURL: realtimeBaseURL(),
    dangerouslyAllowBrowser: true,
  });
  return new OpenAIRealtimeWebSocket({ model: session.model }, direct);
}
