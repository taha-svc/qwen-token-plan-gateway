import { type FormEvent, useState } from "react";
import type { SessionState } from "@/App";
import { AuthCard } from "@/components/AuthCard";
import { ErrorLine } from "@/components/ErrorLine";
import { Field } from "@/components/Field";
import { Button } from "@/components/ui/button";
import { api } from "@/lib/api";

const MIN_PASSWORD = 12;

/** First run: create the admin account with the one-time setup token from the gateway's log. */
export function Setup({ onDone }: { onDone: (state: SessionState) => void }) {
  const [error, setError] = useState<string>();
  const [busy, setBusy] = useState(false);

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const form = Object.fromEntries(new FormData(event.currentTarget)) as Record<string, string>;
    if (form.password !== form.repeat) return setError("The passwords don't match.");
    setBusy(true);
    setError(undefined);
    try {
      onDone(
        await api<SessionState>("setup", {
          method: "POST",
          body: { setup_token: form.setup_token, username: form.username, password: form.password },
        }),
      );
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  }

  return (
    <AuthCard title="Set up the admin account">
      <p className="mb-4 text-sm text-muted-foreground">
        The setup token is in the gateway's log (
        <code className="font-mono">docker logs qwen-token-plan-gateway</code>
        ), or run <code className="font-mono">qwen-token-plan-gateway setup-token</code> for a new one. It is
        valid for one hour.
      </p>
      <form onSubmit={submit} className="grid gap-3.5">
        <Field label="Setup token" name="setup_token" required autoComplete="off" spellCheck={false} />
        <Field label="Username" name="username" required defaultValue="admin" autoComplete="username" />
        <Field
          label={`Password (${MIN_PASSWORD} characters or more)`}
          name="password"
          type="password"
          required
          minLength={MIN_PASSWORD}
          autoComplete="new-password"
        />
        <Field
          label="Repeat password"
          name="repeat"
          type="password"
          required
          minLength={MIN_PASSWORD}
          autoComplete="new-password"
        />
        <ErrorLine error={error} />
        <Button type="submit" disabled={busy} className="mt-1 w-full">
          Create account
        </Button>
      </form>
    </AuthCard>
  );
}
