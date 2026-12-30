/**
 * The chat tab's conversation: the messages on screen, the history sent upstream (never the
 * thinking), one reply in flight that Stop and New conversation can abort, and an activity entry
 * per reply (timing, tokens, searches, the request sent and the raw response).
 */
import OpenAI, { APIUserAbortError } from "openai";
import { useCallback, useRef, useState } from "react";
import { thinkSplitter } from "./thinking";

export type ChatApi = "completions" | "responses";

export interface ChatOptions {
  api: ChatApi;
  model: string;
  stream: boolean;
  /** Responses only: offer the web_search tool. */
  search: boolean;
  /** Search before answering (tool_choice "required") rather than when the model decides. */
  forceSearch: boolean;
  maxSearches: number;
  thinking: "default" | "on" | "off";
  system: string;
}

export interface Message {
  id: number;
  role: "user" | "assistant";
  content: string;
  thinking: string;
  /** How long the model thought, once its answer started. */
  thoughtMs?: number;
  pending: boolean;
  error?: string;
  stopped?: boolean;
}

export interface Search {
  id: number;
  query: string;
  sources: string[];
}

export interface Turn {
  id: number;
  api: ChatApi;
  model: string;
  status: "running" | "done" | "stopped" | "failed";
  took?: number;
  tokens?: string;
  thought?: { ms: number; chars: number };
  searches: Search[];
  /** Web searches Token Plan billed for this reply. */
  searchesBilled?: number;
  request: unknown;
  raw?: unknown;
  error?: string;
}

/** What one reply reports back as it streams. */
interface Sink {
  thinking: (delta: string | undefined | null) => void;
  answer: (delta: string | undefined | null) => void;
  search: (search: Search) => void;
}

interface Outcome {
  raw: unknown;
  tokens?: string;
  searchesBilled?: number;
}

type Turnish = { role: "user" | "assistant"; content: string };

let ids = 0;

export function useChat(client: OpenAI) {
  const [messages, setMessages] = useState<Message[]>([]);
  const [turns, setTurns] = useState<Turn[]>([]);
  const [busy, setBusy] = useState(false);
  const history = useRef<Turnish[]>([]);
  const active = useRef<{ controller: AbortController; done: Promise<void> } | null>(null);

  const patchMessage = useCallback((id: number, patch: (m: Message) => Partial<Message>) => {
    setMessages((ms) => ms.map((m) => (m.id === id ? { ...m, ...patch(m) } : m)));
  }, []);
  const patchTurn = useCallback((id: number, patch: (t: Turn) => Partial<Turn>) => {
    setTurns((ts) => ts.map((t) => (t.id === id ? { ...t, ...patch(t) } : t)));
  }, []);

  const send = useCallback(
    async (text: string, options: ChatOptions) => {
      if (active.current || !text.trim()) return;
      history.current.push({ role: "user", content: text });
      const replyId = ++ids;
      const turnId = replyId;
      setMessages((ms) => [
        ...ms,
        { id: ++ids, role: "user", content: text, thinking: "", pending: false },
        { id: replyId, role: "assistant", content: "", thinking: "", pending: true },
      ]);
      const request = buildRequest(options, history.current);
      setTurns((ts) => [
        { id: turnId, api: options.api, model: options.model, status: "running", searches: [], request },
        ...ts,
      ]);

      const controller = new AbortController();
      let settle = () => {};
      active.current = { controller, done: new Promise((r) => (settle = r)) };
      setBusy(true);
      const started = performance.now();
      let thinkingChars = 0;
      let thoughtMs: number | undefined;
      let reply = "";

      const sink: Sink = {
        thinking(delta) {
          if (!delta || thoughtMs !== undefined) return;
          thinkingChars += delta.length;
          patchMessage(replyId, (m) => ({ thinking: m.thinking + delta }));
        },
        answer(delta) {
          if (!delta) return;
          if (thoughtMs === undefined && thinkingChars > 0) {
            thoughtMs = performance.now() - started;
            const ms = thoughtMs;
            patchMessage(replyId, () => ({ thoughtMs: ms }));
          }
          reply += delta;
          patchMessage(replyId, (m) => ({ content: m.content + delta }));
        },
        search(search) {
          patchTurn(turnId, (t) => ({ searches: [...t.searches, search] }));
        },
      };

      try {
        const outcome =
          options.api === "responses"
            ? await viaResponses(client, request, sink, controller.signal)
            : await viaCompletions(client, request, sink, controller.signal);
        history.current.push({ role: "assistant", content: reply });
        const took = performance.now() - started;
        const thought = thinkingChars > 0 ? { ms: thoughtMs ?? took, chars: thinkingChars } : undefined;
        patchMessage(replyId, () => ({ pending: false, thoughtMs: thought?.ms }));
        patchTurn(turnId, () => ({ status: "done", took, thought, ...outcome }));
      } catch (e) {
        history.current.pop();
        const stopped = e instanceof APIUserAbortError || controller.signal.aborted;
        const message = e instanceof Error ? e.message : String(e);
        const body = e instanceof OpenAI.APIError && e.error ? { error: e.error } : undefined;
        patchMessage(replyId, () => ({ pending: false, stopped, error: stopped ? undefined : message }));
        patchTurn(turnId, () => ({
          status: stopped ? "stopped" : "failed",
          took: performance.now() - started,
          error: stopped ? undefined : message,
          raw: body,
        }));
      } finally {
        active.current = null;
        setBusy(false);
        settle();
      }
    },
    [client, patchMessage, patchTurn],
  );

  const stop = useCallback(() => active.current?.controller.abort(), []);

  const reset = useCallback(async () => {
    const running = active.current;
    if (running) {
      running.controller.abort();
      await running.done;
    }
    history.current = [];
    setMessages([]);
    setTurns([]);
  }, []);

  return { messages, turns, busy, send, stop, reset };
}

/** The request body for the chosen API, as it's sent (and shown in the activity panel). */
export function buildRequest(o: ChatOptions, history: readonly Turnish[]): Record<string, unknown> {
  const thinking = o.thinking === "default" ? {} : { enable_thinking: o.thinking === "on" };
  const system = o.system.trim();
  if (o.api === "completions") {
    return {
      model: o.model,
      messages: [...(system ? [{ role: "system", content: o.system }] : []), ...history],
      stream: o.stream,
      ...(o.stream ? { stream_options: { include_usage: true } } : {}),
      ...thinking,
    };
  }
  return {
    model: o.model,
    input: history.map((m) => ({ role: m.role, content: m.content })),
    stream: o.stream,
    ...(system ? { instructions: o.system } : {}),
    ...(o.search
      ? {
          tools: [{ type: "web_search" }],
          tool_choice: o.forceSearch ? "required" : "auto",
          max_tool_calls: Math.min(5, Math.max(1, o.maxSearches || 2)),
        }
      : {}),
    ...thinking,
  };
}

// The request bodies carry Token Plan's extras (enable_thinking), which the SDK sends as given;
// the casts below hand them over as the SDK's own parameter types.

async function viaCompletions(
  client: OpenAI,
  body: Record<string, unknown>,
  sink: Sink,
  signal: AbortSignal,
): Promise<Outcome> {
  const split = thinkSplitter();
  const content = (delta: string | null | undefined) => {
    if (!delta) return;
    const part = split(delta);
    sink.thinking(part.thinking);
    sink.answer(part.answer);
  };
  const tokens = (u?: { prompt_tokens: number; completion_tokens: number } | null) =>
    u ? `${u.prompt_tokens} in · ${u.completion_tokens} out` : undefined;

  if (body.stream) {
    const stream = await client.chat.completions.create(
      body as unknown as OpenAI.ChatCompletionCreateParamsStreaming,
      { signal },
    );
    let last: unknown;
    let usage: OpenAI.CompletionUsage | null | undefined;
    for await (const chunk of stream) {
      last = chunk;
      const delta = chunk.choices[0]?.delta as
        | { content?: string | null; reasoning_content?: string }
        | undefined;
      sink.thinking(delta?.reasoning_content);
      content(delta?.content);
      if (chunk.usage) usage = chunk.usage;
    }
    throwIfStopped(signal);
    return { raw: last, tokens: tokens(usage) };
  }
  const completion = await client.chat.completions.create(
    body as unknown as OpenAI.ChatCompletionCreateParamsNonStreaming,
    { signal },
  );
  const message = completion.choices[0]?.message as
    | (OpenAI.ChatCompletionMessage & { reasoning_content?: string })
    | undefined;
  sink.thinking(message?.reasoning_content);
  content(message?.content);
  return { raw: completion, tokens: tokens(completion.usage) };
}

/**
 * The SDK's stream iterator ends quietly when its request is aborted rather than throwing, so a
 * stopped reply would otherwise look finished.
 */
function throwIfStopped(signal: AbortSignal): void {
  if (signal.aborted) throw new APIUserAbortError();
}

type SearchItem = { type: "web_search_call"; action?: { query?: string; sources?: { url: string }[] } };
type ResponsesUsage = OpenAI.Responses.ResponseUsage & { x_tools?: { web_search?: { count?: number } } };

const toSearch = (item: SearchItem): Search => ({
  id: ++ids,
  query: item.action?.query ?? "(no query)",
  sources: (item.action?.sources ?? []).slice(0, 8).map((s) => s.url),
});

function outcomeOf(response: OpenAI.Responses.Response | undefined): Outcome {
  const usage = response?.usage as ResponsesUsage | undefined;
  return {
    raw: response,
    tokens: usage ? `${usage.input_tokens} in · ${usage.output_tokens} out` : undefined,
    searchesBilled: usage?.x_tools?.web_search?.count,
  };
}

async function viaResponses(
  client: OpenAI,
  body: Record<string, unknown>,
  sink: Sink,
  signal: AbortSignal,
): Promise<Outcome> {
  if (body.stream) {
    const stream = await client.responses.create(
      body as unknown as OpenAI.Responses.ResponseCreateParamsStreaming,
      {
        signal,
      },
    );
    let final: OpenAI.Responses.Response | undefined;
    for await (const event of stream) {
      switch (event.type) {
        case "response.output_text.delta":
          sink.answer(event.delta);
          break;
        case "response.reasoning_text.delta":
        case "response.reasoning_summary_text.delta":
          sink.thinking(event.delta);
          break;
        case "response.output_item.done":
          if (event.item.type === "web_search_call") sink.search(toSearch(event.item as SearchItem));
          break;
        case "response.completed":
        case "response.incomplete":
          final = event.response;
          break;
        case "response.failed":
          throw new Error(event.response.error?.message ?? "the response failed");
        case "error":
          throw new Error(event.message || "the response failed");
      }
    }
    throwIfStopped(signal);
    return outcomeOf(final);
  }
  const response = await client.responses.create(
    body as unknown as OpenAI.Responses.ResponseCreateParamsNonStreaming,
    {
      signal,
    },
  );
  for (const item of response.output) {
    if (item.type === "web_search_call") sink.search(toSearch(item as SearchItem));
    if (item.type === "reasoning") {
      sink.thinking([...(item.content ?? []), ...item.summary].map((c) => c.text).join("\n"));
    }
    if (item.type === "message") {
      sink.answer(
        item.content
          .filter((c) => c.type === "output_text")
          .map((c) => c.text)
          .join(""),
      );
    }
  }
  return outcomeOf(response);
}
