/** Decisions: typed answers (predicate, choice, score) about an input. */
import { useState } from "react";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { usePlayground } from "./context";
import { Controls, initialModel, ModelSelect, Panel, RunButton, TextAreaField } from "./controls";
import type { TabProps } from "./Playground";
import { ResultPanel, useResult } from "./Result";

export const EXAMPLE_QUESTIONS = [
  { type: "predicate", name: "damaged", instructions: "Does the customer report a damaged item?" },
  {
    type: "choice",
    name: "team",
    instructions: "Which team should handle this?",
    choices: [
      { value: "billing", description: "Refunds and payments" },
      { value: "shipping", description: "Delivery and damage" },
      { value: "support", description: "How to use the product" },
    ],
  },
  {
    type: "score",
    name: "urgency",
    instructions: "How urgent is this?",
    levels: [{ label: "low" }, { label: "medium" }, { label: "high" }],
  },
];

interface Answer {
  type: string;
  name?: string;
  probability?: number;
  choice?: string;
  score?: number;
  confidence?: number;
  probabilities?: { label?: string; value?: string; probability: number }[];
}

const pct = (x: number | undefined) => `${((x ?? 0) * 100).toFixed(0)}%`;

/** One answer in words: how likely, which choice, or which level. */
export function describeAnswer(a: Answer): string {
  if (a.type === "predicate") return `${((a.probability ?? 0) * 100).toFixed(1)}% likely`;
  if (a.type === "choice") return `${a.choice} (confidence ${pct(a.confidence)})`;
  if (a.type === "score") {
    return `${(a.score ?? 0).toFixed(2)} of ${(a.probabilities?.length ?? 1) - 1} (confidence ${pct(a.confidence)})`;
  }
  return "refused";
}

export default function DecisionTab({ family, wanted }: TabProps) {
  const { client } = usePlayground();
  const result = useResult();
  const [model, setModel] = useState(() => initialModel(family, wanted));
  const [input, setInput] = useState("My order arrived with a cracked screen and I want my money back.");
  const [questions, setQuestions] = useState(() => JSON.stringify(EXAMPLE_QUESTIONS, null, 2));

  const decide = async () => {
    let parsed: unknown;
    try {
      parsed = JSON.parse(questions);
    } catch (e) {
      return result.fail(new Error(`Questions aren't valid JSON: ${e instanceof Error ? e.message : e}`));
    }
    const body = { model, input, questions: parsed };
    result.start("decisions", body);
    try {
      const answer = (await client.decisions.create(
        body as unknown as Parameters<typeof client.decisions.create>[0],
      )) as unknown as { answers: Answer[]; usage?: { input_tokens?: number } };
      result.show(
        <Table>
          <TableHeader>
            <TableRow>
              <TableHead>Question</TableHead>
              <TableHead>Type</TableHead>
              <TableHead>Answer</TableHead>
              <TableHead>Spread</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {answer.answers.map((a, i) => (
              <TableRow key={a.name ?? i}>
                <TableCell>{a.name ?? `#${i + 1}`}</TableCell>
                <TableCell>{a.type}</TableCell>
                <TableCell>{describeAnswer(a)}</TableCell>
                <TableCell className="min-w-40 whitespace-normal text-muted-foreground">
                  {(a.probabilities ?? [])
                    .map((p) => `${p.label ?? p.value}: ${pct(p.probability)}`)
                    .join(", ")}
                </TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>,
      );
      result.setRaw(answer);
      result.done(
        answer.usage?.input_tokens !== undefined ? `${answer.usage.input_tokens} input tokens` : undefined,
      );
    } catch (e) {
      result.fail(e);
    }
  };

  return (
    <>
      <Panel title="Decisions" cost="Billed per input token; fast (well under a second).">
        <Controls>
          <ModelSelect family={family} value={model} onChange={setModel} />
        </Controls>
        <TextAreaField label="Input" value={input} onChange={setInput} />
        <TextAreaField
          label="Questions (JSON, OpenAI Decisions format)"
          value={questions}
          onChange={setQuestions}
          rows={12}
          className="max-h-80 font-mono text-sm"
        />
        <RunButton label="Decide" onRun={decide} />
      </Panel>
      <ResultPanel result={result} />
    </>
  );
}
