/** Form controls shared by the playground's tabs. */
import { Loader2 } from "lucide-react";
import { type ReactNode, useId, useState } from "react";
import { SelectField } from "@/components/SelectField";
import { Button } from "@/components/ui/button";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import { Textarea } from "@/components/ui/textarea";
import type { Family } from "@/lib/catalog";

/** The OpenAI voice names the gateway maps to Qwen voices. */
export const VOICES = [
  "alloy",
  "ash",
  "ballad",
  "coral",
  "echo",
  "fable",
  "nova",
  "onyx",
  "sage",
  "shimmer",
  "verse",
  "marin",
  "cedar",
] as const;

/** Each alias (shown with what it maps to), then the model itself. */
export function modelOptions(family: Family): [string, string][] {
  return family.models.flatMap((m) => [
    ...m.aliases.map((a): [string, string] => [a, `${a} → ${m.id}`]),
    [m.id, m.in_plan ? m.id : `${m.id} (not in your plan)`] as [string, string],
  ]);
}

/** The model a tab starts on: the deep-linked one if the family serves it, else the first option. */
export function initialModel(family: Family, wanted: string | null, preferred?: string): string {
  const values = modelOptions(family).map(([v]) => v);
  for (const candidate of [wanted, preferred]) if (candidate && values.includes(candidate)) return candidate;
  return values[0] ?? "";
}

export function ModelSelect({
  family,
  value,
  onChange,
}: {
  family: Family;
  value: string;
  onChange: (model: string) => void;
}) {
  return <SelectField label="Model" value={value} options={modelOptions(family)} onChange={onChange} />;
}

/** A tab's controls: title, what it costs, then the fields. */
export function Panel({ title, cost, children }: { title: string; cost: string; children: ReactNode }) {
  return (
    <section className="mb-5 rounded-xl border bg-card p-4 text-card-foreground shadow-sm md:p-5">
      <h2 className="font-semibold">{title}</h2>
      <p className="mb-4 text-sm text-muted-foreground">{cost}</p>
      <div className="grid grid-cols-[minmax(0,1fr)] gap-4">{children}</div>
    </section>
  );
}

/** A row of short controls that wraps on phones. */
export function Controls({ children }: { children: ReactNode }) {
  return (
    <div className="grid grid-cols-[minmax(0,1fr)] items-start gap-3 sm:grid-cols-2 lg:grid-cols-4">
      {children}
    </div>
  );
}

export function Toggle({
  label,
  checked,
  onChange,
  disabled,
}: {
  label: string;
  checked: boolean;
  onChange: (on: boolean) => void;
  disabled?: boolean;
}) {
  const id = useId();
  return (
    <div className="flex items-center gap-2">
      <Switch id={id} checked={checked} onCheckedChange={onChange} disabled={disabled} />
      <Label htmlFor={id} className={disabled ? "opacity-50" : undefined}>
        {label}
      </Label>
    </div>
  );
}

export function TextAreaField({
  label,
  value,
  onChange,
  rows = 3,
  className,
  maxLength,
}: {
  label: string;
  value: string;
  onChange: (text: string) => void;
  rows?: number;
  className?: string;
  maxLength?: number;
}) {
  const id = useId();
  return (
    <div className="grid gap-1.5">
      <Label htmlFor={id} className="text-muted-foreground">
        {label}
      </Label>
      <Textarea
        id={id}
        rows={rows}
        value={value}
        maxLength={maxLength}
        spellCheck={className?.includes("font-mono") ? false : undefined}
        className={className}
        onChange={(e) => onChange(e.target.value)}
      />
    </div>
  );
}

/** The tab's main button; spins and ignores clicks while its work runs. */
export function RunButton({ label, onRun }: { label: string; onRun: () => Promise<void> }) {
  const [running, setRunning] = useState(false);
  const run = async () => {
    if (running) return;
    setRunning(true);
    try {
      await onRun();
    } finally {
      setRunning(false);
    }
  };
  return (
    <div>
      <Button onClick={run} disabled={running} aria-busy={running}>
        {running && <Loader2 className="animate-spin" aria-hidden />}
        {label}
      </Button>
    </div>
  );
}
