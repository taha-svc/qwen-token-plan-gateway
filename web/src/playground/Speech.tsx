/** Text to speech: synthesize, play, download, or hand the clip to Transcription. */
import { useEffect, useState } from "react";
import { Field } from "@/components/Field";
import { SelectField } from "@/components/SelectField";
import { bytes } from "@/lib/format";
import { href } from "@/lib/router";
import { usePlayground } from "./context";
import { Controls, initialModel, ModelSelect, Panel, RunButton, TextAreaField, VOICES } from "./controls";
import type { TabProps } from "./Playground";
import { ResultPanel, useResult } from "./Result";

const FORMATS = ["mp3", "wav", "opus", "aac", "flac"] as const;
type Format = (typeof FORMATS)[number];

interface Clip {
  url: string;
  format: Format;
  size: number;
  contentType: string;
}

export default function SpeechTab({ family, wanted }: TabProps) {
  const { client, setLastClip } = usePlayground();
  const result = useResult();
  const [model, setModel] = useState(() => initialModel(family, wanted));
  const [voice, setVoice] = useState("alloy");
  const [format, setFormat] = useState<Format>("mp3");
  const [speed, setSpeed] = useState("1");
  const [text, setText] = useState("Hello! This is the token plan gateway speaking.");
  const [instructions, setInstructions] = useState("");
  const [clip, setClip] = useState<Clip | null>(null);

  // The object URL lives as long as the clip it plays.
  useEffect(
    () => () => {
      if (clip) URL.revokeObjectURL(clip.url);
    },
    [clip],
  );

  const synthesize = async () => {
    if (!text.trim()) return result.fail(new Error("Enter some text."));
    const body = {
      model,
      voice,
      input: text,
      response_format: format,
      speed: Number(speed),
      ...(instructions.trim() ? { instructions } : {}),
    };
    result.start("audio/speech", body);
    try {
      const res = await client.audio.speech.create(body);
      const blob = await res.blob();
      setLastClip({ blob, format });
      setClip({
        url: URL.createObjectURL(blob),
        format,
        size: blob.size,
        contentType: res.headers.get("content-type") ?? "",
      });
      result.done(`${body.input.length} characters`);
    } catch (e) {
      setClip(null);
      result.fail(e);
    }
  };

  return (
    <>
      <Panel title="Text to speech" cost="Billed per character.">
        <Controls>
          <ModelSelect family={family} value={model} onChange={setModel} />
          <SelectField label="Voice" value={voice} options={VOICES.map((v) => [v, v])} onChange={setVoice} />
          <SelectField
            label="Format"
            value={format}
            options={FORMATS.map((f) => [f, f])}
            onChange={(f) => setFormat(f as Format)}
          />
          <Field
            label="Speed"
            type="number"
            min={0.5}
            max={2}
            step={0.1}
            value={speed}
            onChange={(e) => setSpeed(e.target.value)}
          />
        </Controls>
        <p className="-mt-2 text-xs text-muted-foreground">OpenAI voice names map to Qwen voices.</p>
        <TextAreaField label="Text" value={text} onChange={setText} maxLength={4096} />
        <Field
          label="Instructions (optional)"
          placeholder="e.g. cheerful, a little fast"
          value={instructions}
          onChange={(e) => setInstructions(e.target.value)}
        />
        <RunButton label="Synthesize" onRun={synthesize} />
      </Panel>
      <ResultPanel result={result} />
      {clip && result.state.phase === "done" && (
        <section aria-label="Clip" className="-mt-3 mb-5 grid gap-2 rounded-xl border bg-card p-4 md:p-5">
          {/* biome-ignore lint/a11y/useMediaCaption: synthesized speech has no caption track */}
          <audio controls autoPlay src={clip.url} className="w-full" />
          <p className="flex flex-wrap gap-x-2 text-sm">
            <a className="text-primary underline" href={clip.url} download={`speech.${clip.format}`}>
              Download
            </a>
            <span className="text-muted-foreground">
              {bytes(clip.size)}, {clip.contentType}
            </span>
            <a
              className="text-primary underline"
              href={href("playground", { api: "transcription", source: "last" })}
            >
              Transcribe this clip
            </a>
          </p>
        </section>
      )}
    </>
  );
}
