/**
 * A tab's result: status (running, done in N s, or the error), the rendered output, the request
 * that was sent and the raw response.
 */
import { Loader2 } from "lucide-react";
import { type ReactNode, useCallback, useRef, useState } from "react";
import { Badge } from "@/components/ui/badge";
import { duration } from "@/lib/format";

export type ResultState =
  | { phase: "idle" }
  | { phase: "running"; path: string; request: string }
  | { phase: "done"; path: string; request: string; took: number; note?: string }
  | { phase: "failed"; path?: string; request?: string; message: string };

export interface ResultControl {
  state: ResultState;
  output: ReactNode;
  raw: unknown;
  /** Starts a run: shows the request and clears the last output. */
  start: (path: string, request: unknown) => void;
  show: (output: ReactNode) => void;
  setRaw: (raw: unknown) => void;
  done: (note?: string) => void;
  fail: (error: unknown) => void;
}

const pretty = (request: unknown) =>
  typeof request === "string" ? request : JSON.stringify(request, null, 2);

/** The error's message, and its JSON body as the raw response when the gateway sent one. */
function describe(error: unknown): { message: string; body?: unknown } {
  if (error instanceof Error) {
    const body = (error as { error?: unknown }).error;
    return { message: error.message, body: body ? { error: body } : undefined };
  }
  return { message: String(error) };
}

export function useResult(): ResultControl {
  const [state, setState] = useState<ResultState>({ phase: "idle" });
  const [output, setOutput] = useState<ReactNode>(null);
  const [raw, setRawState] = useState<unknown>(undefined);
  const started = useRef(0);

  const start = useCallback((path: string, request: unknown) => {
    started.current = performance.now();
    setState({ phase: "running", path, request: pretty(request) });
    setOutput(null);
    setRawState(undefined);
  }, []);
  const done = useCallback((note?: string) => {
    setState((s) =>
      s.phase === "running" ? { ...s, phase: "done", took: performance.now() - started.current, note } : s,
    );
  }, []);
  const fail = useCallback((error: unknown) => {
    const { message, body } = describe(error);
    setState((s) => ({
      phase: "failed",
      message,
      path: s.phase === "idle" ? undefined : s.path,
      request: s.phase === "idle" ? undefined : s.request,
    }));
    if (body) setRawState(body);
  }, []);
  return { state, output, raw, start, show: setOutput, setRaw: setRawState, done, fail };
}

export function ResultPanel({ result }: { result: ResultControl }) {
  const { state, output, raw } = result;
  if (state.phase === "idle") return null;
  return (
    <section
      aria-label="Result"
      className="mb-5 grid grid-cols-[minmax(0,1fr)] gap-3 rounded-xl border bg-card p-4 text-card-foreground shadow-sm md:p-5"
    >
      <h2 className="font-semibold">Result</h2>
      <div className="flex flex-wrap items-center gap-2 text-sm text-muted-foreground" role="status">
        {state.phase === "running" && (
          <>
            <Loader2 className="size-4 animate-spin" aria-hidden /> POST /v1/{state.path}…
          </>
        )}
        {state.phase === "done" && (
          <>
            <Badge variant="outline" className="border-good/50 text-good">
              done
            </Badge>
            in {duration(state.took)}
            {state.note ? ` · ${state.note}` : ""}
          </>
        )}
      </div>
      {state.phase === "failed" && (
        <p
          role="alert"
          className="rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-sm text-destructive"
        >
          {state.message}
        </p>
      )}
      {output && <div className="grid grid-cols-[minmax(0,1fr)] gap-3">{output}</div>}
      {"request" in state && state.request && (
        <Disclosure summary={`Request: POST /v1/${state.path}`} text={state.request} />
      )}
      {raw !== undefined && <Disclosure summary="Raw response" text={JSON.stringify(raw, null, 2)} />}
    </section>
  );
}

/** A collapsed block of JSON or text. */
export function Disclosure({ summary, text }: { summary: string; text: string }) {
  return (
    <details className="min-w-0 rounded-lg border">
      <summary className="cursor-pointer px-3 py-2 text-sm font-medium select-none">{summary}</summary>
      <pre className="max-h-96 overflow-auto border-t bg-muted p-3 font-mono text-xs leading-relaxed">
        {text}
      </pre>
    </details>
  );
}
