/**
 * Hash routes: #/<page>?<params>. why: hash routes need no server fallback, and the links the
 * Models page, bookmarks and the README use (#/playground?api=…&model=…) keep working.
 */
import { useEffect, useState } from "react";

export const PAGES = ["overview", "models", "playground", "keys", "usage", "videos", "account"] as const;
export type Page = (typeof PAGES)[number];

export interface Route {
  page: Page;
  params: URLSearchParams;
}

/** Parses a location hash; anything unknown is the overview. */
export function parseHash(hash: string): Route {
  const [path = "", query = ""] = hash.replace(/^#\/?/, "").split("?");
  const page = (PAGES as readonly string[]).includes(path) ? (path as Page) : "overview";
  return { page, params: new URLSearchParams(query) };
}

export function href(page: Page, params?: Record<string, string>): string {
  const query = params ? new URLSearchParams(params).toString() : "";
  return `#/${page}${query ? `?${query}` : ""}`;
}

/** Changes the query of the current page without a navigation (no hashchange, no re-render). */
export function replaceParams(page: Page, params: Record<string, string>): void {
  history.replaceState(null, "", href(page, params));
}

export function useHashRoute(): Route {
  const [route, setRoute] = useState(() => parseHash(location.hash));
  useEffect(() => {
    const update = () => setRoute(parseHash(location.hash));
    window.addEventListener("hashchange", update);
    return () => window.removeEventListener("hashchange", update);
  }, []);
  return route;
}
