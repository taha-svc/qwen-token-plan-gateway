import { cn } from "cn";
import { Loader2 } from "lucide-react";
import { useEffect, useRef } from "react";
import { Markdown } from "./Markdown";
import { Thinking } from "./Thinking";
import type { Message } from "./useChat";

/** The conversation, kept scrolled to the newest text while it streams. */
export function MessageList({ messages }: { messages: Message[] }) {
  const log = useRef<HTMLDivElement>(null);
  const last = messages.at(-1);
  // Scroll the conversation itself, not the page (scrollIntoView would drag the page along on
  // every streamed word).
  // biome-ignore lint/correctness/useExhaustiveDependencies: scroll whenever the newest text grows
  useEffect(() => {
    const el = log.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [messages.length, last?.content, last?.thinking]);

  return (
    <div ref={log} role="log" aria-label="Conversation" className="flex-1 overflow-y-auto p-3 md:p-4">
      {messages.length === 0 && (
        <p className="text-sm text-muted-foreground">Ask anything. Every reply spends Token Plan credits.</p>
      )}
      <div className="grid gap-3">
        {messages.map((m) => (
          <div
            key={m.id}
            data-role={m.role}
            className={cn(
              "max-w-[min(100%,46rem)] rounded-2xl px-3.5 py-2.5",
              m.role === "user"
                ? "justify-self-end bg-primary text-primary-foreground"
                : "justify-self-start bg-muted",
            )}
          >
            {m.role === "user" ? (
              <p className="whitespace-pre-wrap">{m.content}</p>
            ) : (
              <>
                {m.thinking && <Thinking text={m.thinking} thoughtMs={m.thoughtMs} />}
                {m.content && <Markdown text={m.content} />}
                {m.pending && !m.content && !m.thinking && (
                  <Loader2
                    className="size-4 animate-spin text-muted-foreground"
                    aria-label="Waiting for the reply"
                  />
                )}
                {m.stopped && <p className="text-sm text-muted-foreground">Stopped.</p>}
                {m.error && (
                  <p role="alert" className="text-sm text-destructive">
                    {m.error}
                  </p>
                )}
              </>
            )}
          </div>
        ))}
      </div>
    </div>
  );
}
