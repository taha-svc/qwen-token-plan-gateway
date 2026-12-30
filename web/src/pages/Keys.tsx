import { type FormEvent, useState } from "react";
import { PageHeader } from "@/components/AppShell";
import { ConfirmAction } from "@/components/ConfirmAction";
import { CopyButton } from "@/components/CopyButton";
import { ErrorLine } from "@/components/ErrorLine";
import { Field } from "@/components/Field";
import { Section } from "@/components/Section";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { api, useApi } from "@/lib/api";
import { dateTime, utcDay } from "@/lib/format";

interface ManagedKey {
  id: string;
  name: string;
  label: string;
  created_at: number;
  revoked_at: number | null;
}
interface Keys {
  managed: ManagedKey[];
  external: { label: string }[];
}
interface Created {
  key: string;
  name: string;
}

export default function KeysPage() {
  const keys = useApi<Keys>("keys");
  const [created, setCreated] = useState<Created>();
  const [error, setError] = useState<string>();
  const [busy, setBusy] = useState(false);

  async function create(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const form = event.currentTarget;
    const name = String(new FormData(form).get("name") ?? "");
    setBusy(true);
    try {
      setCreated(await api<Created>("keys", { method: "POST", body: { name } }));
      setError(undefined);
      form.reset();
      keys.reload();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  }

  return (
    <>
      <PageHeader
        title="Client keys"
        lede="Keys that may call /v1. Keys made here work at once and can be revoked at any time."
      />
      {created && (
        <div className="mb-5 rounded-xl border border-warn/60 bg-card p-4 md:p-5">
          <strong>Key "{created.name}" created.</strong>
          <p className="mb-3 text-sm text-muted-foreground">
            Copy it now: it is shown only once, and only its fingerprint is stored.
          </p>
          <div className="flex gap-2">
            <Input
              readOnly
              value={created.key}
              aria-label="New key"
              className="font-mono"
              onFocus={(e) => e.target.select()}
            />
            <CopyButton text={created.key} />
          </div>
        </div>
      )}
      <Section title="New key">
        <form onSubmit={create} className="flex flex-col gap-3 md:flex-row md:items-end">
          <div className="md:w-80">
            <Field label="Name" name="name" required maxLength={64} placeholder="e.g. Mobile app" />
          </div>
          <Button type="submit" disabled={busy}>
            Create key
          </Button>
        </form>
        <div className="mt-3">
          <ErrorLine error={error} />
        </div>
      </Section>
      <Section title="Created here">
        <ErrorLine error={keys.error} />
        {keys.data &&
          (keys.data.managed.length ? (
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>Name</TableHead>
                  <TableHead>Fingerprint</TableHead>
                  <TableHead>Created</TableHead>
                  <TableHead>Status</TableHead>
                  <TableHead />
                </TableRow>
              </TableHeader>
              <TableBody>
                {keys.data.managed.map((k) => (
                  <KeyRow key={k.id} k={k} onChanged={keys.reload} onError={setError} />
                ))}
              </TableBody>
            </Table>
          ) : (
            <p className="text-muted-foreground">No keys yet.</p>
          ))}
      </Section>
      <Section title="From configuration">
        <p className="mb-3 text-sm text-muted-foreground">
          TPG_API_KEYS, digests, or a file, command or Vault source. Change these where they are set.
        </p>
        {keys.data &&
          (keys.data.external.length ? (
            <ul className="grid gap-1 font-mono text-sm">
              {keys.data.external.map((k) => (
                <li key={k.label}>{k.label}</li>
              ))}
            </ul>
          ) : (
            <p className="text-muted-foreground">None.</p>
          ))}
      </Section>
    </>
  );
}

function KeyRow({
  k,
  onChanged,
  onError,
}: {
  k: ManagedKey;
  onChanged: () => void;
  onError: (e: string) => void;
}) {
  const [editing, setEditing] = useState(false);
  const [name, setName] = useState(k.name);
  const path = `keys/${encodeURIComponent(k.id)}`;
  const act = async (call: () => Promise<unknown>) => {
    try {
      await call();
      setEditing(false);
      onChanged();
    } catch (e) {
      onError((e as Error).message);
    }
  };
  return (
    <TableRow>
      <TableCell>
        {editing ? (
          <div className="flex gap-2">
            <Input
              value={name}
              maxLength={64}
              aria-label="Key name"
              autoFocus
              onChange={(e) => setName(e.target.value)}
              className="h-8 w-48"
            />
            <Button size="sm" onClick={() => act(() => api(path, { method: "PATCH", body: { name } }))}>
              Save
            </Button>
            <Button size="sm" variant="ghost" onClick={() => setEditing(false)}>
              Cancel
            </Button>
          </div>
        ) : (
          k.name
        )}
      </TableCell>
      <TableCell className="font-mono">{k.label}</TableCell>
      <TableCell>{dateTime(k.created_at)}</TableCell>
      <TableCell>
        {k.revoked_at ? (
          <Badge variant="outline" className="text-muted-foreground">
            revoked {utcDay(k.revoked_at)}
          </Badge>
        ) : (
          <Badge variant="outline" className="border-good/50 text-good">
            active
          </Badge>
        )}
      </TableCell>
      <TableCell className="text-right whitespace-nowrap">
        {!k.revoked_at && !editing && (
          <>
            <Button size="sm" variant="ghost" onClick={() => setEditing(true)}>
              Rename
            </Button>
            <ConfirmAction
              trigger={
                <Button size="sm" variant="ghost" className="text-destructive">
                  Revoke
                </Button>
              }
              title={`Revoke "${k.name}"?`}
              description="Anything using it stops working immediately."
              confirmLabel="Revoke"
              onConfirm={() => act(() => api(path, { method: "DELETE" }))}
            />
          </>
        )}
      </TableCell>
    </TableRow>
  );
}
