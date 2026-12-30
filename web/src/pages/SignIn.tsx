import { type FormEvent, useState } from "react";
import type { SessionState } from "@/App";
import { AuthCard } from "@/components/AuthCard";
import { ErrorLine } from "@/components/ErrorLine";
import { Field } from "@/components/Field";
import { Button } from "@/components/ui/button";
import { api } from "@/lib/api";

export function SignIn({ source, onDone }: { source?: string; onDone: (state: SessionState) => void }) {
  const [error, setError] = useState<string>();
  const [busy, setBusy] = useState(false);

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    setBusy(true);
    setError(undefined);
    try {
      onDone(
        await api<SessionState>("login", {
          method: "POST",
          body: Object.fromEntries(new FormData(event.currentTarget)),
        }),
      );
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  }

  return (
    <AuthCard title="Sign in">
      {source === "config" && (
        <p className="mb-4 text-center text-sm text-muted-foreground">
          This account is set in the gateway's configuration.
        </p>
      )}
      <form onSubmit={submit} className="grid gap-3.5">
        <Field label="Username" name="username" required autoComplete="username" autoFocus />
        <Field label="Password" name="password" type="password" required autoComplete="current-password" />
        <ErrorLine error={error} />
        <Button type="submit" disabled={busy} className="mt-1 w-full">
          Sign in
        </Button>
      </form>
    </AuthCard>
  );
}
