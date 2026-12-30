/**
 * Chat: Chat Completions or Responses, streaming or not, with optional web search (Responses
 * only) and the model's thinking shown collapsed above each answer.
 */
import { Send, Square } from "lucide-react";
import { type KeyboardEvent, useState } from "react";
import { Field } from "@/components/Field";
import { SelectField } from "@/components/SelectField";
import { Button } from "@/components/ui/button";
import { Textarea } from "@/components/ui/textarea";
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group";
import { usePlayground } from "../context";
import { Controls, initialModel, ModelSelect, Panel, TextAreaField, Toggle } from "../controls";
import type { TabProps } from "../Playground";
import { Activity } from "./Activity";
import { MessageList } from "./MessageList";
import { type ChatApi, type ChatOptions, useChat } from "./useChat";

/** The model measured to search reliably through Token Plan's Responses API. */
export const SEARCH_MODEL = "deepseek-v4.1-flash-1017";

const THINKING: [ChatOptions["thinking"], string][] = [
  ["default", "Model default"],
  ["on", "On"],
  ["off", "Off"],
];

export default function ChatTab({ family, wanted, params }: TabProps) {
  const { client } = usePlayground();
  const chat = useChat(client);
  const [api, setApi] = useState<ChatApi>(params.get("mode") === "responses" ? "responses" : "completions");
  const [model, setModel] = useState(() => initialModel(family, wanted));
  const [stream, setStream] = useState(true);
  const [search, setSearch] = useState(false);
  const [forceSearch, setForceSearch] = useState(true);
  const [maxSearches, setMaxSearches] = useState("2");
  const [thinking, setThinking] = useState<ChatOptions["thinking"]>("default");
  const [system, setSystem] = useState("");
  const [draft, setDraft] = useState("");

  const responses = api === "responses";
  const searching = responses && search;
  const searchModelServed = family.models.some(
    (m) => m.id === SEARCH_MODEL || m.aliases.includes(SEARCH_MODEL),
  );

  const send = () => {
    const text = draft;
    if (!text.trim() || chat.busy) return;
    setDraft("");
    void chat.send(text, {
      api,
      model,
      stream,
      search: searching,
      forceSearch,
      maxSearches: Number(maxSearches),
      thinking,
      system,
    });
  };
  const onKey = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
      e.preventDefault();
      send();
    }
  };

  return (
    <>
      <Panel
        title="Chat"
        cost="Text models are billed in tokens by Token Plan (not counted under Usage); each web search is billed too."
      >
        <div>
          <ToggleGroup
            type="single"
            variant="outline"
            value={api}
            onValueChange={(v) => v && setApi(v as ChatApi)}
            aria-label="API"
          >
            {(
              [
                ["completions", "Chat Completions"],
                ["responses", "Responses"],
              ] as const
            ).map(([value, label]) => (
              <ToggleGroupItem
                key={value}
                value={value}
                className="px-3 data-[state=on]:bg-primary data-[state=on]:text-primary-foreground"
              >
                {label}
              </ToggleGroupItem>
            ))}
          </ToggleGroup>
        </div>
        <Controls>
          <ModelSelect family={family} value={model} onChange={setModel} />
          <SelectField
            label="Thinking"
            value={thinking}
            options={THINKING}
            onChange={(v) => setThinking(v as ChatOptions["thinking"])}
          />
          {searching && (
            <Field
              label="Max searches"
              type="number"
              min={1}
              max={5}
              value={maxSearches}
              onChange={(e) => setMaxSearches(e.target.value)}
            />
          )}
        </Controls>
        <div className="flex flex-wrap items-center gap-x-6 gap-y-3">
          <Toggle label="Stream" checked={stream} onChange={setStream} />
          <Toggle label="Web search" checked={searching} onChange={setSearch} disabled={!responses} />
          {searching && (
            <Toggle label="Always search first" checked={forceSearch} onChange={setForceSearch} />
          )}
          <Button variant="outline" size="sm" className="ml-auto" onClick={() => void chat.reset()}>
            New conversation
          </Button>
        </div>
        {!responses && <p className="text-sm text-muted-foreground">Web search needs the Responses API.</p>}
        {searching && model !== SEARCH_MODEL && searchModelServed && (
          <p className="text-sm text-muted-foreground">
            Web search works best with {SEARCH_MODEL}.{" "}
            <Button variant="link" size="sm" className="h-auto p-0" onClick={() => setModel(SEARCH_MODEL)}>
              Use {SEARCH_MODEL}
            </Button>
          </p>
        )}
        <TextAreaField
          label="Instructions (system prompt, optional)"
          value={system}
          onChange={setSystem}
          rows={2}
        />
      </Panel>

      <div className="grid items-start gap-5 lg:grid-cols-[minmax(0,1fr)_340px]">
        <section
          aria-label="Chat"
          className="flex h-[min(70dvh,600px)] min-h-96 flex-col overflow-hidden rounded-xl border bg-card shadow-sm"
        >
          <MessageList messages={chat.messages} />
          <div className="flex items-end gap-2 border-t p-2.5">
            <Textarea
              aria-label="Message"
              placeholder="Message…"
              rows={1}
              value={draft}
              onChange={(e) => setDraft(e.target.value)}
              onKeyDown={onKey}
              className="max-h-40 min-h-10 resize-none"
            />
            {chat.busy ? (
              <Button variant="outline" size="icon" onClick={chat.stop} aria-label="Stop">
                <Square />
              </Button>
            ) : (
              <Button size="icon" onClick={send} disabled={!draft.trim()} aria-label="Send">
                <Send />
              </Button>
            )}
          </div>
        </section>
        <Activity turns={chat.turns} />
      </div>
    </>
  );
}
