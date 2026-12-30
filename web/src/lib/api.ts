/**
 * The admin JSON API (/admin/api/*): the session cookie travels automatically, state-changing
 * requests carry the CSRF token, and a "not signed in" answer from any call signs the UI out.
 */
import { useCallback, useEffect, useState } from "react";

/** An error answer from the gateway, with its OpenAI-style code and message. */
export class ApiError extends Error {
  constructor(
    readonly status: number,
    readonly code: string | undefined,
    message: string,
    readonly body: unknown = null,
  ) {
    super(message);
  }

  static async from(res: Response): Promise<ApiError> {
    const body = await res.json().catch(() => null);
    const error = (body as { error?: { message?: string; code?: string } } | null)?.error;
    return new ApiError(res.status, error?.code, error?.message ?? `request failed (${res.status})`, body);
  }
}

let csrf: string | null = null;
let onSignedOut: () => void = () => {};

/** The session's CSRF token (kept in memory only; the cookie is HttpOnly). */
export function setCsrf(token: string | null): void {
  csrf = token;
}

/** What to do when the gateway says the session is gone (App shows sign-in). */
export function onSessionEnded(handler: () => void): void {
  onSignedOut = handler;
}

/**
 * fetch for the admin origin: same-origin credentials, the CSRF header on anything but GET, and
 * sign-out on 401 not_signed_in. Returns the Response for the caller to read.
 */
export async function sessionFetch(input: RequestInfo | URL, init: RequestInit = {}): Promise<Response> {
  const method = (init.method ?? "GET").toUpperCase();
  const headers = new Headers(init.headers);
  if (method !== "GET" && method !== "HEAD" && csrf) headers.set("x-csrf-token", csrf);
  const res = await fetch(input, { ...init, headers, credentials: "same-origin" });
  if (res.status === 401) {
    const err = await ApiError.from(res.clone());
    if (err.code === "not_signed_in") {
      csrf = null;
      onSignedOut();
    }
  }
  return res;
}

/** A JSON call to /admin/api/<path>; throws ApiError on an error answer. */
export async function api<T = unknown>(
  path: string,
  options: { method?: string; body?: unknown } = {},
): Promise<T> {
  const { method = "GET", body } = options;
  let res: Response;
  try {
    res = await sessionFetch(`/admin/api/${path}`, {
      method,
      headers: {
        accept: "application/json",
        ...(body === undefined ? {} : { "content-type": "application/json" }),
      },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  } catch {
    throw new ApiError(0, "network", "The gateway didn't answer.");
  }
  if (!res.ok) throw await ApiError.from(res);
  return (res.status === 204 ? null : await res.json()) as T;
}

export interface Loaded<T> {
  data: T | undefined;
  error: Error | undefined;
  loading: boolean;
  reload: () => void;
}

/** Loads /admin/api/<path> when the component mounts (and on reload()). */
export function useApi<T>(path: string): Loaded<T> {
  const [state, setState] = useState<{ data?: T; error?: Error; loading: boolean }>({ loading: true });
  const [generation, setGeneration] = useState(0);
  // biome-ignore lint/correctness/useExhaustiveDependencies: changing `generation` is how reload() loads again.
  useEffect(() => {
    let current = true;
    setState((s) => ({ ...s, loading: true }));
    api<T>(path).then(
      (data) => current && setState({ data, loading: false }),
      (error: Error) => current && setState({ error, loading: false }),
    );
    return () => {
      current = false;
    };
  }, [path, generation]);
  const reload = useCallback(() => setGeneration((g) => g + 1), []);
  return { data: state.data, error: state.error, loading: state.loading, reload };
}
