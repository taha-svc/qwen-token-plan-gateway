/** Readable names of the usage kinds the gateway records (state.rs `kind`). */
export const USAGE_KINDS: Record<string, string> = {
  speech_characters: "Speech (characters)",
  transcription_seconds: "Transcription (seconds)",
  images: "Images",
  videos: "Videos",
  decision_input_tokens: "Decisions (input tokens)",
  realtime_seconds: "Realtime (session seconds)",
  realtime_tokens: "Realtime (tokens)",
};

export const kindName = (kind: string) => USAGE_KINDS[kind] ?? kind;

/** "Name (key-1234abcd)" when the key has a name, else its label. */
export function keyName(names: Record<string, string>, label: string): string {
  return names[label] ? `${names[label]} (${label})` : label;
}
