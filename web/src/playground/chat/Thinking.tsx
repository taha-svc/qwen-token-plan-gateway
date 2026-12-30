import { duration } from "@/lib/format";

/** The model's reasoning, collapsed above its answer: "Thinking…" while it streams, then how long. */
export function Thinking({ text, thoughtMs }: { text: string; thoughtMs?: number }) {
  return (
    <details className="mb-2 text-[13px] text-muted-foreground">
      <summary className="cursor-pointer font-semibold select-none">
        {thoughtMs === undefined ? "Thinking…" : `Thought for ${duration(thoughtMs)}`}
      </summary>
      <div className="mt-2 max-h-80 overflow-y-auto border-l-2 pl-2.5 whitespace-pre-wrap">{text}</div>
    </details>
  );
}
