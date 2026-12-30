/** Speech to text, from an uploaded file, the last speech clip, or a recording. */
import { toFile } from "openai";
import { useEffect, useRef, useState } from "react";
import { Field } from "@/components/Field";
import { SelectField } from "@/components/SelectField";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group";
import { bytes } from "@/lib/format";
import { usePlayground } from "./context";
import { Controls, initialModel, ModelSelect, Panel, RunButton } from "./controls";
import type { TabProps } from "./Playground";
import { ResultPanel, useResult } from "./Result";

const FORMATS = ["json", "verbose_json", "text", "srt", "vtt"] as const;
type Format = (typeof FORMATS)[number];
type Source = "file" | "last" | "record";

export default function TranscriptionTab({ family, wanted, params }: TabProps) {
  const { client, lastClip } = usePlayground();
  const result = useResult();
  const [model, setModel] = useState(() => initialModel(family, wanted));
  const [format, setFormat] = useState<Format>("json");
  const [language, setLanguage] = useState("");
  const [prompt, setPrompt] = useState("");
  const [source, setSource] = useState<Source>(() => (params.get("source") === "last" ? "last" : "file"));
  const [file, setFile] = useState<File | null>(null);
  const recorder = useRecorder();

  // "Transcribe this clip" links here with ?source=last.
  const linkedSource = params.get("source");
  useEffect(() => {
    if (linkedSource === "last") setSource("last");
  }, [linkedSource]);

  const audio = (): { blob: Blob; name: string } | null => {
    if (source === "file") return file && { blob: file, name: file.name };
    if (source === "last") return lastClip && { blob: lastClip.blob, name: `speech.${lastClip.format}` };
    return recorder.recording && { blob: recorder.recording, name: "recording.webm" };
  };

  const transcribe = async () => {
    const picked = audio();
    if (!picked) return result.fail(new Error("Choose an audio source first."));
    const fields: Record<string, string> = {
      model,
      response_format: format,
      ...(format === "verbose_json" ? { "timestamp_granularities[]": "word" } : {}),
      ...(language.trim() ? { language: language.trim() } : {}),
      ...(prompt.trim() ? { prompt: prompt.trim() } : {}),
    };
    const summary = Object.entries(fields)
      .map(([k, v]) => `${k}=${v}`)
      .concat(`file=<${picked.name}, ${bytes(picked.blob.size)}>`)
      .join("\n");
    result.start("audio/transcriptions", `multipart/form-data\n${summary}`);
    try {
      const params = {
        file: await toFile(picked.blob, picked.name),
        model,
        response_format: format,
        ...(format === "verbose_json" ? { timestamp_granularities: ["word" as const] } : {}),
        ...(language.trim() ? { language: language.trim() } : {}),
        ...(prompt.trim() ? { prompt: prompt.trim() } : {}),
      };
      const answer: unknown = await client.audio.transcriptions.create(params);
      if (typeof answer === "string") {
        result.show(
          <pre className="overflow-x-auto rounded-lg bg-muted p-3 font-mono text-sm whitespace-pre-wrap">
            {answer}
          </pre>,
        );
        result.done(format);
      } else {
        const json = answer as { text: string; usage?: { seconds?: number } };
        result.show(<p className="whitespace-pre-wrap">{json.text}</p>);
        result.setRaw(json);
        result.done(json.usage?.seconds ? `${json.usage.seconds} s of audio` : undefined);
      }
    } catch (e) {
      result.fail(e);
    }
  };

  const note =
    source === "last"
      ? lastClip
        ? `${lastClip.format}, ${bytes(lastClip.blob.size)}`
        : "Synthesize something on the Speech tab first."
      : source === "record"
        ? recorder.status
        : "";

  return (
    <>
      <Panel title="Speech to text" cost="Billed per second of audio.">
        <Controls>
          <ModelSelect family={family} value={model} onChange={setModel} />
          <SelectField
            label="Response format"
            value={format}
            options={FORMATS.map((f) => [f, f])}
            onChange={(f) => setFormat(f as Format)}
          />
          <Field
            label="Language (optional)"
            placeholder="en"
            maxLength={8}
            value={language}
            onChange={(e) => setLanguage(e.target.value)}
          />
        </Controls>
        <div className="grid gap-2">
          <Label className="text-muted-foreground">Audio</Label>
          <ToggleGroup
            type="single"
            variant="outline"
            value={source}
            onValueChange={(v) => v && setSource(v as Source)}
            aria-label="Audio"
            className="flex-wrap"
          >
            {(
              [
                ["file", "Upload"],
                ["last", "Last speech clip"],
                ["record", "Record"],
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
          <div className="flex flex-wrap items-center gap-3">
            {source === "file" && (
              <Input
                type="file"
                accept="audio/*,video/*"
                aria-label="Audio file"
                className="max-w-sm"
                onChange={(e) => setFile(e.target.files?.[0] ?? null)}
              />
            )}
            {source === "record" && (
              <Button variant="outline" onClick={recorder.toggle} disabled={recorder.pending}>
                {recorder.active ? "Stop recording" : recorder.recording ? "Record again" : "Start recording"}
              </Button>
            )}
            {note && <span className="text-sm text-muted-foreground">{note}</span>}
          </div>
        </div>
        <Field
          label="Prompt (optional)"
          placeholder="names or terms that appear in the audio"
          maxLength={400}
          value={prompt}
          onChange={(e) => setPrompt(e.target.value)}
        />
        <RunButton label="Transcribe" onRun={transcribe} />
      </Panel>
      <ResultPanel result={result} />
    </>
  );
}

/**
 * A microphone recording (MediaRecorder). One recording at a time: clicks while the microphone is
 * being acquired are ignored, and a stream that arrives after the tab unmounted is released at
 * once, so nothing keeps recording without a control to stop it.
 */
function useRecorder() {
  const recorder = useRef<MediaRecorder | null>(null);
  // Synchronous, unlike state: set before getUserMedia so a second click can't start another.
  const acquiring = useRef(false);
  const unmounted = useRef(false);
  const [active, setActive] = useState(false);
  const [pending, setPending] = useState(false);
  const [recording, setRecording] = useState<Blob | null>(null);
  const [status, setStatus] = useState("");

  useEffect(() => {
    unmounted.current = false;
    return () => {
      unmounted.current = true;
      const r = recorder.current;
      if (r && r.state !== "inactive") r.stop();
    };
  }, []);

  const toggle = async () => {
    if (recorder.current) {
      recorder.current.stop();
      return;
    }
    if (acquiring.current) return;
    acquiring.current = true;
    setPending(true);
    try {
      const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
      if (unmounted.current) {
        for (const track of stream.getTracks()) track.stop();
        return;
      }
      const chunks: Blob[] = [];
      const r = new MediaRecorder(stream);
      r.ondataavailable = (e) => chunks.push(e.data);
      r.onstop = () => {
        for (const track of stream.getTracks()) track.stop();
        recorder.current = null;
        if (unmounted.current) return;
        const blob = new Blob(chunks, { type: r.mimeType || "audio/webm" });
        setActive(false);
        setRecording(blob);
        setStatus(`Recorded ${bytes(blob.size)}.`);
      };
      recorder.current = r;
      r.start();
      setActive(true);
      setStatus("Recording…");
    } catch (e) {
      if (!unmounted.current)
        setStatus(`Microphone unavailable: ${e instanceof Error ? e.message : String(e)}`);
    } finally {
      acquiring.current = false;
      if (!unmounted.current) setPending(false);
    }
  };

  return { active, pending, recording, status, toggle };
}
