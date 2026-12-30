/**
 * The session gate (setup, sign-in or the signed-in shell) and the page routes. Each page is its
 * own lazy chunk, so the playground's libraries load only when it opens.
 */
import { type ComponentType, lazy, Suspense, useCallback, useEffect, useMemo, useState } from "react";
import { AppShell } from "@/components/AppShell";
import { PageBoundary } from "@/components/PageBoundary";
import { api, onSessionEnded, setCsrf } from "@/lib/api";
import { type Page, useHashRoute } from "@/lib/router";
import { type Session, SessionCtx } from "@/lib/session";
import { Setup } from "@/pages/Setup";
import { SignIn } from "@/pages/SignIn";

export const PRODUCT = "Qwen Token Plan Gateway";

/** The answer of /admin/api/state (and of setup and login). */
export interface SessionState {
  mode: "setup" | "login" | "signed_in";
  username?: string;
  account_source?: string;
  csrf?: string;
}

const PAGES: Record<Page, { title: string; component: ComponentType }> = {
  overview: { title: "Overview", component: lazy(() => import("@/pages/Overview")) },
  models: { title: "Models", component: lazy(() => import("@/pages/Models")) },
  playground: { title: "Playground", component: lazy(() => import("@/playground/Playground")) },
  keys: { title: "Keys", component: lazy(() => import("@/pages/Keys")) },
  usage: { title: "Usage", component: lazy(() => import("@/pages/Usage")) },
  videos: { title: "Videos", component: lazy(() => import("@/pages/Videos")) },
  account: { title: "Account", component: lazy(() => import("@/pages/Account")) },
};

export function setTitle(section?: string): void {
  document.title = section ? `${section} · ${PRODUCT}` : PRODUCT;
}

type Gate =
  | { kind: "loading" }
  | { kind: "error"; message: string }
  | { kind: "setup" }
  | { kind: "login"; source?: string }
  | { kind: "in"; session: Session };

export function App() {
  const [gate, setGate] = useState<Gate>({ kind: "loading" });

  const enter = useCallback((state: SessionState) => {
    if (state.mode === "signed_in" && state.csrf && state.username) {
      setCsrf(state.csrf);
      setGate({
        kind: "in",
        session: { csrf: state.csrf, username: state.username, source: state.account_source },
      });
      if (location.hash === "" || location.hash === "#/") location.hash = "#/overview";
    } else if (state.mode === "setup") {
      setGate({ kind: "setup" });
    } else {
      setGate({ kind: "login", source: state.account_source });
    }
  }, []);

  const boot = useCallback(() => {
    api<SessionState>("state").then(enter, (e: Error) => setGate({ kind: "error", message: e.message }));
  }, [enter]);

  useEffect(() => {
    // A "not signed in" answer from any call (an expired session) goes back to sign-in.
    onSessionEnded(() => {
      setCsrf(null);
      boot();
    });
    boot();
  }, [boot]);

  switch (gate.kind) {
    case "loading":
      return <p className="p-8 text-muted-foreground">Loading…</p>;
    case "error":
      return (
        <p role="alert" className="p-8 text-destructive">
          {gate.message}
        </p>
      );
    case "setup":
      return <Setup onDone={enter} />;
    case "login":
      return <SignIn source={gate.source} onDone={enter} />;
    case "in":
      return <SignedIn session={gate.session} onSignedOut={boot} />;
  }
}

function SignedIn({ session, onSignedOut }: { session: Session; onSignedOut: () => void }) {
  const route = useHashRoute();
  const { title, component: Component } = PAGES[route.page];
  useEffect(() => {
    setTitle(title);
  }, [title]);

  const signOut = useCallback(async () => {
    try {
      await api("logout", { method: "POST" });
    } catch {
      // Already signed out on the server: nothing left to undo.
    }
    setCsrf(null);
    location.hash = "";
    onSignedOut();
  }, [onSignedOut]);
  const context = useMemo(() => ({ ...session, signOut }), [session, signOut]);

  return (
    <SessionCtx.Provider value={context}>
      <AppShell page={route.page}>
        {/* key: a new page (or new params) gets a fresh boundary and fresh state. */}
        <PageBoundary key={route.page}>
          <Suspense fallback={<p className="text-muted-foreground">Loading…</p>}>
            <Component />
          </Suspense>
        </PageBoundary>
      </AppShell>
    </SessionCtx.Provider>
  );
}
