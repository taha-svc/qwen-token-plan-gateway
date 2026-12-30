/** Who is signed in, for the shell and the pages. */
import { createContext, useContext } from "react";

export interface Session {
  csrf: string;
  username: string;
  /** Where the admin account comes from: "config" (env/config file) or "ui" (set up here). */
  source: string | undefined;
}

export interface SessionContext extends Session {
  signOut: () => Promise<void>;
}

export const SessionCtx = createContext<SessionContext | null>(null);

export function useSession(): SessionContext {
  const session = useContext(SessionCtx);
  if (!session) throw new Error("useSession outside a signed-in page");
  return session;
}
