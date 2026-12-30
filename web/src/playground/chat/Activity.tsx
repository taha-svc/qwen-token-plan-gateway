import { Loader2 } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { duration, number } from "@/lib/format";
import { Disclosure } from "../Result";
import type { Turn } from "./useChat";

/** One entry per reply, newest first: what was sent, what came back, and what it cost. */
export function Activity({ turns }: { turns: Turn[] }) {
  return (
    <section aria-label="Activity" className="rounded-xl border bg-card p-4 text-card-foreground shadow-sm">
      <h2 className="mb-3 font-semibold">Activity</h2>
      {turns.length === 0 ? (
        <p className="text-sm text-muted-foreground">
          Each reply's timing, tokens, searches and raw request appear here.
        </p>
      ) : (
        <ol className="grid grid-cols-[minmax(0,1fr)] gap-4">
          {turns.map((t) => (
            <li
              key={t.id}
              className="grid grid-cols-[minmax(0,1fr)] gap-2 border-b pb-4 last:border-b-0 last:pb-0"
            >
              <TurnSummary turn={t} />
              {t.searches.map((s) => (
                <div key={s.id} className="text-sm">
                  <strong className="font-medium">Searched: {s.query}</strong>
                  {s.sources.length > 0 && (
                    <ol className="mt-1 list-decimal pl-5 text-muted-foreground">
                      {s.sources.map((url) => (
                        <li key={url} className="break-all">
                          <a href={url} target="_blank" rel="noopener noreferrer" className="underline">
                            {url}
                          </a>
                        </li>
                      ))}
                    </ol>
                  )}
                </div>
              ))}
              {t.error && (
                <p role="alert" className="text-sm text-destructive">
                  {t.error}
                </p>
              )}
              <Disclosure
                summary={`Request: POST /v1/${t.api === "responses" ? "responses" : "chat/completions"}`}
                text={JSON.stringify(t.request, null, 2)}
              />
              {t.raw !== undefined && (
                <Disclosure
                  summary="Raw response (last event when streaming)"
                  text={JSON.stringify(t.raw, null, 2)}
                />
              )}
            </li>
          ))}
        </ol>
      )}
    </section>
  );
}

function TurnSummary({ turn: t }: { turn: Turn }) {
  if (t.status === "running") {
    return (
      <p className="flex items-center gap-2 text-sm text-muted-foreground" role="status">
        <Loader2 className="size-4 animate-spin" aria-hidden /> Working…
      </p>
    );
  }
  const parts = [
    `${t.model} · ${duration(t.took ?? 0)}`,
    t.tokens,
    t.thought && `thought ${duration(t.thought.ms)} (${number(t.thought.chars)} chars)`,
    t.searchesBilled && `${t.searchesBilled} web search${t.searchesBilled === 1 ? "" : "es"} billed`,
    t.status === "stopped" && "stopped",
  ].filter(Boolean);
  return (
    <p className="flex flex-wrap items-center gap-x-2 gap-y-1 text-sm text-muted-foreground">
      <Badge variant="outline">{t.api === "responses" ? "Responses" : "Chat Completions"}</Badge>
      {parts.join(" · ")}
    </p>
  );
}
