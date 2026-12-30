/**
 * Video generation: the most expensive API, and a started job can't be cancelled, so each run
 * asks first. The job is polled until it finishes; the Videos page and the gateway's own poller
 * keep tracking it if this page is left.
 */
import { useEffect, useRef, useState } from "react";
import { ConfirmAction } from "@/components/ConfirmAction";
import { Field } from "@/components/Field";
import { SelectField } from "@/components/SelectField";
import { Button } from "@/components/ui/button";
import { duration } from "@/lib/format";
import { usePlayground } from "./context";
import { Controls, initialModel, ModelSelect, Panel, TextAreaField } from "./controls";
import type { TabProps } from "./Playground";
import { ResultPanel, useResult } from "./Result";

const SIZES = ["854x480", "1280x720", "720x1280", "1920x1080"] as const;

/** Poll soon (short jobs and tests finish fast), then back off to every 10 s. */
export function pollDelays(): () => number {
  let next = 3_000;
  return () => {
    const delay = next;
    next = Math.min(10_000, Math.round(next * 1.5));
    return delay;
  };
}

const sleep = (ms: number, signal: AbortSignal) =>
  new Promise<void>((resolve) => {
    const timer = setTimeout(resolve, ms);
    signal.addEventListener("abort", () => {
      clearTimeout(timer);
      resolve();
    });
  });

export default function VideoTab({ family, wanted }: TabProps) {
  const { client } = usePlayground();
  const result = useResult();
  const [model, setModel] = useState(() => initialModel(family, wanted));
  const [seconds, setSeconds] = useState("4");
  const [size, setSize] = useState<string>("854x480");
  const [prompt, setPrompt] = useState("A red paper lantern drifting over a calm lake at dusk");
  const [running, setRunning] = useState(false);
  const [progress, setProgress] = useState("");
  // Polling stops when the playground is left.
  const alive = useRef(new AbortController());
  useEffect(() => {
    const controller = new AbortController();
    alive.current = controller;
    return () => controller.abort();
  }, []);

  const generate = async () => {
    const body = { model, prompt, seconds: String(seconds), size };
    setRunning(true);
    result.start("videos", body);
    const started = performance.now();
    const signal = alive.current.signal;
    try {
      let video = await client.videos.create(body as unknown as Parameters<typeof client.videos.create>[0]);
      const delay = pollDelays();
      while ((video.status === "queued" || video.status === "in_progress") && !signal.aborted) {
        setProgress(
          `${video.id}: ${video.status.replace("_", " ")} · ${duration(performance.now() - started)} so far`,
        );
        await sleep(delay(), signal);
        if (signal.aborted) return;
        video = await client.videos.retrieve(video.id);
      }
      setProgress("");
      result.setRaw(video);
      if (video.status === "completed") {
        const src = `/admin/api/playground/videos/${encodeURIComponent(video.id)}/content`;
        result.show(
          <>
            {/* biome-ignore lint/a11y/useMediaCaption: a generated clip has no caption track */}
            <video controls src={src} className="w-full max-w-2xl rounded-lg border bg-black" />
            <a className="text-sm text-primary underline" href={src} download={`${video.id}.mp4`}>
              Download
            </a>
          </>,
        );
        result.done(`${video.seconds} s, ${video.size}`);
      } else {
        result.fail(new Error(video.error?.message ?? "the video failed"));
      }
    } catch (e) {
      setProgress("");
      result.fail(e);
    } finally {
      setRunning(false);
    }
  };

  return (
    <>
      <Panel
        title="Video generation"
        cost="The most expensive API: confirm before each job. Results also appear on the Videos page."
      >
        <Controls>
          <ModelSelect family={family} value={model} onChange={setModel} />
          <Field
            label="Length (seconds)"
            type="number"
            min={2}
            max={45}
            value={seconds}
            onChange={(e) => setSeconds(e.target.value)}
          />
          <SelectField label="Size" value={size} options={SIZES.map((s) => [s, s])} onChange={setSize} />
        </Controls>
        <TextAreaField label="Prompt" value={prompt} onChange={setPrompt} />
        <div>
          {prompt.trim() ? (
            <ConfirmAction
              trigger={<Button disabled={running}>Generate video</Button>}
              title={`Generate a ${seconds}-second ${size} video?`}
              description="Video is the most expensive API, and a started job can't be cancelled."
              confirmLabel="Generate"
              destructive={false}
              onConfirm={generate}
            />
          ) : (
            <Button onClick={() => result.fail(new Error("Enter a prompt."))}>Generate video</Button>
          )}
        </div>
        {progress && (
          <p role="status" className="text-sm text-muted-foreground">
            {progress}
          </p>
        )}
      </Panel>
      <ResultPanel result={result} />
    </>
  );
}
