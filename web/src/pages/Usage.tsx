import { PageHeader } from "@/components/AppShell";
import { ErrorLine } from "@/components/ErrorLine";
import { Section } from "@/components/Section";
import { SelectField } from "@/components/SelectField";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { useApi } from "@/lib/api";
import { number, utcDay } from "@/lib/format";
import { keyName, kindName } from "@/lib/kinds";
import { href, useHashRoute } from "@/lib/router";

interface UsageRow {
  day: number;
  key: string;
  kind: string;
  requests: number;
  units: number;
}
interface Usage {
  rows: UsageRow[];
  key_names: Record<string, string>;
}

const PERIODS = [
  ["7", "Last 7 days"],
  ["30", "Last 30 days"],
  ["90", "Last 90 days"],
] as const;

/** Totals per key and kind, largest first within each kind. */
export function totals(rows: UsageRow[]) {
  const byKey = new Map<string, { key: string; kind: string; requests: number; units: number }>();
  for (const r of rows) {
    const id = `${r.key}\u0000${r.kind}`;
    const t = byKey.get(id) ?? { key: r.key, kind: r.kind, requests: 0, units: 0 };
    t.requests += r.requests;
    t.units += r.units;
    byKey.set(id, t);
  }
  const max: Record<string, number> = {};
  for (const t of byKey.values()) max[t.kind] = Math.max(max[t.kind] ?? 0, t.units);
  return [...byKey.values()]
    .sort((a, b) => a.kind.localeCompare(b.kind) || b.units - a.units)
    .map((t) => ({ ...t, share: t.units / (max[t.kind] || 1) }));
}

export default function UsagePage() {
  const { params } = useHashRoute();
  const days = PERIODS.some(([d]) => d === params.get("days")) ? (params.get("days") as string) : "30";
  const { data, error } = useApi<Usage>(`usage?days=${days}`);
  return (
    <>
      <PageHeader
        title="Usage"
        lede="What each key used, by UTC day. The gateway counts what it sends; your Token Plan console is the bill."
      />
      <div className="mb-4 md:w-56">
        <SelectField
          label="Period"
          value={days}
          options={PERIODS}
          onChange={(d) => {
            location.hash = href("usage", { days: d });
          }}
        />
      </div>
      <ErrorLine error={error} />
      {data &&
        (data.rows.length ? (
          <>
            <Section title="Totals">
              <Table>
                <TableHeader>
                  <TableRow>
                    <TableHead>Kind</TableHead>
                    <TableHead>Key</TableHead>
                    <TableHead className="text-right">Requests</TableHead>
                    <TableHead className="text-right">Units</TableHead>
                    <TableHead className="w-[30%] min-w-24" />
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {totals(data.rows).map((t) => (
                    <TableRow key={`${t.key}-${t.kind}`}>
                      <TableCell>{kindName(t.kind)}</TableCell>
                      <TableCell>{keyName(data.key_names, t.key)}</TableCell>
                      <TableCell className="text-right tabular-nums">{number(t.requests)}</TableCell>
                      <TableCell className="text-right tabular-nums">{number(t.units)}</TableCell>
                      <TableCell>
                        <div
                          role="presentation"
                          className="h-1.5 rounded-full bg-primary"
                          style={{ width: `${Math.max(2, t.share * 100)}%` }}
                        />
                      </TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            </Section>
            <Section title="By day">
              <Table>
                <TableHeader>
                  <TableRow>
                    <TableHead>Day (UTC)</TableHead>
                    <TableHead>Key</TableHead>
                    <TableHead>Kind</TableHead>
                    <TableHead className="text-right">Requests</TableHead>
                    <TableHead className="text-right">Units</TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {data.rows.map((r) => (
                    <TableRow key={`${r.day}-${r.key}-${r.kind}`}>
                      <TableCell>{utcDay(r.day)}</TableCell>
                      <TableCell>{keyName(data.key_names, r.key)}</TableCell>
                      <TableCell>{kindName(r.kind)}</TableCell>
                      <TableCell className="text-right tabular-nums">{number(r.requests)}</TableCell>
                      <TableCell className="text-right tabular-nums">{number(r.units)}</TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            </Section>
          </>
        ) : (
          <Section>
            <p className="text-muted-foreground">Nothing used in this period.</p>
          </Section>
        ))}
    </>
  );
}
