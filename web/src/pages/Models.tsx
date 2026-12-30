import { useEffect, useState } from "react";
import { PageHeader } from "@/components/AppShell";
import { CodeBlock } from "@/components/CodeBlock";
import { ErrorLine } from "@/components/ErrorLine";
import { Section } from "@/components/Section";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { type Catalog, callName, type Family, fillExample, loadCatalog } from "@/lib/catalog";
import { number } from "@/lib/format";
import { href, useHashRoute } from "@/lib/router";

export default function ModelsPage() {
  const [catalog, setCatalog] = useState<Catalog>();
  const [error, setError] = useState<Error>();
  const { params } = useHashRoute();
  const want = params.get("api");

  useEffect(() => {
    loadCatalog(true).then(setCatalog, setError);
  }, []);
  useEffect(() => {
    if (catalog && want) document.getElementById(`api-${want}`)?.scrollIntoView();
  }, [catalog, want]);

  return (
    <>
      <PageHeader
        title="Models"
        lede="What each API does, which models serve it, and how to call it. Click a model to see its examples."
      />
      <ErrorLine error={error} />
      {catalog?.catalog_error && (
        <p role="alert" className="mb-4 text-sm text-destructive">
          Token Plan's model list couldn't be read ({catalog.catalog_error}); showing the gateway's aliases
          only.
        </p>
      )}
      {catalog && (
        <>
          <nav aria-label="APIs" className="mb-5 flex flex-wrap gap-2">
            {catalog.families.map((f) => (
              <a
                key={f.id}
                href={href("models", { api: f.id })}
                className="rounded-full border bg-card px-3.5 py-1.5 text-sm hover:bg-accent"
              >
                {f.title}
              </a>
            ))}
          </nav>
          {catalog.families.map((f) => (
            <FamilyCard key={f.id} family={f} days={catalog.usage_days} />
          ))}
        </>
      )}
    </>
  );
}

function FamilyCard({ family: f, days }: { family: Family; days: number }) {
  const first = f.models.find((m) => m.in_plan) ?? f.models[0];
  const [selected, setSelected] = useState(first ? callName(first) : "model-id");
  const pick = (name: string) => (
    <Button
      key={name}
      variant="link"
      size="sm"
      className="h-auto p-0 font-mono"
      onClick={() => setSelected(name)}
    >
      {name}
    </Button>
  );

  return (
    <section id={`api-${f.id}`} className="scroll-mt-28">
      <Section>
        <div className="mb-2 flex flex-wrap items-baseline gap-x-3 gap-y-1">
          <h2 className="text-lg font-semibold">{f.title}</h2>
          <span className="font-mono text-sm text-muted-foreground">
            {f.method} {f.endpoint}
          </span>
        </div>
        <p className="mb-3">{f.summary}</p>
        {f.usage ? (
          <p className="mb-3 flex flex-wrap items-baseline gap-x-2 text-sm">
            <span className="text-muted-foreground">Last {days} days</span>
            <strong>
              {number(f.usage.units)} {f.usage.unit}
            </strong>
            <span className="text-muted-foreground">{number(f.usage.requests)} requests, all keys</span>
          </p>
        ) : (
          f.id !== "chat" && (
            <p className="mb-3 text-sm text-muted-foreground">No usage recorded for this API.</p>
          )
        )}
        {f.notes.length > 0 && (
          <ul className="mb-3 list-disc space-y-1 pl-5 text-sm text-muted-foreground">
            {f.notes.map((n) => (
              <li key={n}>{n}</li>
            ))}
          </ul>
        )}
        {f.models.length ? (
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>Model</TableHead>
                <TableHead>Aliases</TableHead>
                <TableHead>Limits</TableHead>
                <TableHead />
              </TableRow>
            </TableHeader>
            <TableBody>
              {f.models.map((m) => (
                <TableRow key={m.id}>
                  <TableCell className="space-x-2">
                    {pick(m.id)}
                    {!m.in_plan && (
                      <Badge variant="outline" className="border-warn/50 text-warn">
                        not in your plan
                      </Badge>
                    )}
                  </TableCell>
                  <TableCell>
                    <div className="flex flex-wrap gap-x-3">
                      {m.aliases.length ? (
                        m.aliases.map(pick)
                      ) : (
                        <span className="text-muted-foreground">—</span>
                      )}
                    </div>
                  </TableCell>
                  <TableCell className="min-w-40 whitespace-normal text-muted-foreground">
                    {m.notes.join(" · ") || "—"}
                  </TableCell>
                  <TableCell className="text-right">
                    {f.playground && (
                      <Button asChild size="sm" variant="outline">
                        <a href={href("playground", { api: f.id, model: callName(m) })}>Try</a>
                      </Button>
                    )}
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        ) : (
          <p className="text-muted-foreground">No model on your plan serves this API.</p>
        )}
        {f.examples && (
          <div className="mt-4">
            <h3 className="font-semibold">Call it (model {selected})</h3>
            <CodeBlock label="curl" code={fillExample(f.examples.curl, selected)} />
            <CodeBlock label="Python (openai SDK)" code={fillExample(f.examples.python, selected)} />
          </div>
        )}
      </Section>
    </section>
  );
}
