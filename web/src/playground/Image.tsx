/** Image generation. */
import { useEffect, useRef, useState } from "react";
import { Field } from "@/components/Field";
import { SelectField } from "@/components/SelectField";
import { usePlayground } from "./context";
import { Controls, initialModel, ModelSelect, Panel, RunButton, TextAreaField } from "./controls";
import type { TabProps } from "./Playground";
import { ResultPanel, useResult } from "./Result";

/** A base64 image as a blob: URL (lighter than a data: URL, and downloadable everywhere). */
function blobUrl(b64: string, mime: string): string {
  const bytes = Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
  return URL.createObjectURL(new Blob([bytes], { type: mime }));
}

const SIZES = ["1024x1024", "1536x1024", "1024x1536", "1280x720", "auto"] as const;
const FORMATS = ["png", "jpeg", "webp"] as const;

export default function ImageTab({ family, wanted }: TabProps) {
  const { client } = usePlayground();
  const result = useResult();
  const [model, setModel] = useState(() => initialModel(family, wanted));
  const [size, setSize] = useState<string>("1024x1024");
  const [format, setFormat] = useState<string>("png");
  const [count, setCount] = useState("1");
  const [prompt, setPrompt] = useState("A red paper lantern on a wooden table, flat illustration");
  // The last run's blob: URLs, freed by the next run or when the playground is left.
  const urls = useRef<string[]>([]);
  const release = () => {
    for (const url of urls.current) URL.revokeObjectURL(url);
    urls.current = [];
  };
  // biome-ignore lint/correctness/useExhaustiveDependencies: release reads only the ref
  useEffect(() => release, []);

  const generate = async () => {
    if (!prompt.trim()) return result.fail(new Error("Enter a prompt."));
    const body = {
      model,
      prompt,
      size: size as "1024x1024",
      output_format: format as "png",
      n: Number(count),
    };
    release();
    result.start("images/generations", body);
    try {
      const answer = await client.images.generate(body);
      const ext = answer.output_format ?? "png";
      const mime = ext === "jpeg" ? "image/jpeg" : `image/${ext}`;
      const images = (answer.data ?? []).map((d) => (d.b64_json ? blobUrl(d.b64_json, mime) : (d.url ?? "")));
      urls.current = images.filter((u) => u.startsWith("blob:"));
      result.show(
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
          {images.map((src, i) => (
            <figure key={src} className="flex flex-col gap-1.5">
              <img src={src} alt={body.prompt} className="block h-auto w-full rounded-lg border bg-muted" />
              <figcaption>
                <a className="text-sm text-primary underline" href={src} download={`image-${i + 1}.${ext}`}>
                  Download
                </a>
              </figcaption>
            </figure>
          ))}
        </div>,
      );
      // Base64 images are summarised: thousands of characters of them help no one.
      result.setRaw({
        ...answer,
        data: answer.data?.map((d) =>
          d.b64_json ? { b64_json: `<${d.b64_json.length} base64 characters>` } : d,
        ),
      });
      result.done(`${images.length} image(s), ${answer.size ?? body.size}`);
    } catch (e) {
      result.fail(e);
    }
  };

  return (
    <>
      <Panel title="Image generation" cost="Billed per image (roughly 30–60 s each).">
        <Controls>
          <ModelSelect family={family} value={model} onChange={setModel} />
          <SelectField label="Size" value={size} options={SIZES.map((s) => [s, s])} onChange={setSize} />
          <SelectField
            label="Format"
            value={format}
            options={FORMATS.map((f) => [f, f])}
            onChange={setFormat}
          />
          <Field
            label="Images"
            type="number"
            min={1}
            max={4}
            value={count}
            onChange={(e) => setCount(e.target.value)}
          />
        </Controls>
        <TextAreaField label="Prompt" value={prompt} onChange={setPrompt} />
        <RunButton label="Generate" onRun={generate} />
      </Panel>
      <ResultPanel result={result} />
    </>
  );
}
