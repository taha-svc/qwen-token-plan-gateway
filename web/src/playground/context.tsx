/** What the playground's tabs share: the SDK client, the catalog, and the last speech clip. */
import type OpenAI from "openai";
import { createContext, useContext } from "react";
import type { Family } from "@/lib/catalog";

/** A clip from the Speech tab, so Transcription can use it without a file. */
export interface SpeechClip {
  blob: Blob;
  format: string;
}

export interface Playground {
  client: OpenAI;
  /** The catalog family for a tab (an empty one if the catalog lacks it). */
  family: (id: string) => Family;
  lastClip: SpeechClip | null;
  setLastClip: (clip: SpeechClip) => void;
}

export const PlaygroundCtx = createContext<Playground | null>(null);

export function usePlayground(): Playground {
  const playground = useContext(PlaygroundCtx);
  if (!playground) throw new Error("usePlayground outside the playground");
  return playground;
}
