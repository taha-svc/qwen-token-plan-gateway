import { type FormEvent, useState } from "react";
import { PageHeader } from "@/components/AppShell";
import { ErrorLine } from "@/components/ErrorLine";
import { Field } from "@/components/Field";
import { Section } from "@/components/Section";
import { Button } from "@/components/ui/button";
import { api } from "@/lib/api";
import { useSession } from "@/lib/session";

export default function AccountPage() {
  const { username, source } = useSession();
  const [error, setError] = useState<string>();
  const [done, setDone] = useState(false);
  const [busy, setBusy] = useState(false);

  async function change(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const form = event.currentTarget;
    setBusy(true);
    try {
      await api("password", { method: "POST", body: Object.fromEntries(new FormData(form)) });
      form.reset();
      setError(undefined);
      setDone(true);
    } catch (e) {
      setDone(false);
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  }

  return (
    <>
      <PageHeader title="Account" lede="The admin account for this gateway." />
      <Section title={username}>
        <p className="text-sm text-muted-foreground">
          {source === "config"
            ? "This account is set in the gateway's configuration (TPG_ADMIN_PASSWORD or TPG_ADMIN_PASSWORD_HASH). Change it there."
            : "Created on the setup page and stored in the gateway's database."}
        </p>
      </Section>
      {source !== "config" && (
        <Section title="Change password">
          <form onSubmit={change} className="grid max-w-md gap-3.5">
            <Field
              label="Current password"
              name="current_password"
              type="password"
              required
              autoComplete="current-password"
            />
            <Field
              label="New password (12 characters or more)"
              name="new_password"
              type="password"
              required
              minLength={12}
              autoComplete="new-password"
            />
            <ErrorLine error={error} />
            {done && (
              <p role="status" className="text-sm text-good">
                Password changed. Other sessions were signed out.
              </p>
            )}
            <Button type="submit" disabled={busy} className="justify-self-start">
              Change password
            </Button>
          </form>
        </Section>
      )}
    </>
  );
}
