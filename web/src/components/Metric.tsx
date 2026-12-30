import { cn } from "cn";
import { Card, CardContent } from "@/components/ui/card";

export type Tone = "good" | "bad" | undefined;

/** A key number with its label and a note, for the overview's grid. */
export function Metric({
  label,
  value,
  note,
  tone,
}: {
  label: string;
  value: string;
  note?: string;
  tone?: Tone;
}) {
  return (
    <Card className="gap-0 py-0">
      <CardContent className="px-3.5 py-3 md:px-5 md:py-4">
        <div className="text-sm text-muted-foreground">{label}</div>
        <div
          className={cn(
            "mt-0.5 text-xl font-bold tracking-tight md:text-2xl",
            tone === "good" && "text-good",
            tone === "bad" && "text-destructive",
          )}
        >
          {value}
        </div>
        {note && <div className="mt-0.5 text-sm break-words text-muted-foreground">{note}</div>}
      </CardContent>
    </Card>
  );
}
