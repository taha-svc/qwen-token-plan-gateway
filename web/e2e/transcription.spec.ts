import path from "node:path";
import { expect, test } from "./fixtures";

const SAMPLE = path.resolve(import.meta.dirname, "../../tests/fixtures/tts_sample.mp3");
const FOX = "The quick brown fox jumps over the lazy dog.";

for (const format of ["json", "verbose_json", "text", "srt", "vtt"]) {
  test(`transcribes an uploaded file as ${format}`, async ({ signedIn: page }) => {
    await page.goto("/admin#/playground?api=transcription");
    await page.getByRole("tabpanel").getByLabel("Response format").selectOption(format);
    await page.getByRole("tabpanel").getByLabel("Audio file").setInputFiles(SAMPLE);
    await page.getByRole("button", { name: "Transcribe" }).click();
    const result = page.getByRole("region", { name: "Result" });
    await expect(result.getByRole("status")).toContainText("done");
    await expect(result).toContainText(FOX);
    if (format === "srt")
      await expect(result.locator("pre").first()).toContainText(/\d{2}:\d{2}:\d{2},\d{3} --> /);
    if (format === "vtt") await expect(result.locator("pre").first()).toContainText("WEBVTT");
    await result.getByText("Request: POST /v1/audio/transcriptions").click();
    await expect(result.getByText(/file=<tts_sample\.mp3/)).toBeVisible();
    if (format === "verbose_json")
      await expect(result.getByText("timestamp_granularities[]=word")).toBeVisible();
  });
}

test("records from the microphone and transcribes the recording", async ({ signedIn: page }) => {
  await page.goto("/admin#/playground?api=transcription");
  await page.getByRole("radio", { name: "Record" }).click();
  await page.getByRole("button", { name: "Start recording" }).click();
  await expect(page.getByText("Recording…")).toBeVisible();
  await page.waitForTimeout(1200);
  await page.getByRole("button", { name: "Stop recording" }).click();
  await expect(page.getByText(/^Recorded .+\.$/)).toBeVisible();
  await page.getByRole("button", { name: "Transcribe" }).click();
  const result = page.getByRole("region", { name: "Result" });
  await expect(result.getByRole("status")).toContainText("done");
  // The fake answers audio it doesn't know with "chunk N."
  await expect(result).toContainText(/chunk \d+\./);
  await expect(page.getByRole("button", { name: "Record again" })).toBeVisible();
});

test("needs an audio source", async ({ signedIn: page }) => {
  await page.goto("/admin#/playground?api=transcription");
  await page.getByRole("button", { name: "Transcribe" }).click();
  await expect(page.getByRole("region", { name: "Result" }).getByRole("alert")).toHaveText(
    "Choose an audio source first.",
  );
  await page.getByRole("radio", { name: "Last speech clip" }).click();
  await expect(page.getByText("Synthesize something on the Speech tab first.")).toBeVisible();
});

/** Holds every getUserMedia call for `ms`, and records the streams it returns. */
async function slowMicrophone(page: import("@playwright/test").Page, ms: number) {
  await page.addInitScript((delay) => {
    const w = window as unknown as { __streams: MediaStream[] };
    w.__streams = [];
    const original = navigator.mediaDevices.getUserMedia.bind(navigator.mediaDevices);
    navigator.mediaDevices.getUserMedia = async (constraints) => {
      await new Promise((r) => setTimeout(r, delay));
      const stream = await original(constraints);
      w.__streams.push(stream);
      return stream;
    };
  }, ms);
}

const liveStreams = (page: import("@playwright/test").Page) =>
  page.evaluate(
    () =>
      (window as unknown as { __streams: MediaStream[] }).__streams.filter((s) =>
        s.getTracks().some((t) => t.readyState === "live"),
      ).length,
  );

test("a second click while the microphone opens doesn't start a second recording", async ({
  signedIn: page,
}) => {
  await slowMicrophone(page, 800);
  await page.goto("/admin#/playground?api=transcription");
  await page.getByRole("radio", { name: "Record" }).click();
  const start = page.getByRole("button", { name: "Start recording" });
  await start.click();
  await expect(start).toBeDisabled();
  await start.click({ force: true });
  await expect(page.getByRole("button", { name: "Stop recording" })).toBeVisible();
  await page.waitForTimeout(900);
  expect(
    await page.evaluate(() => (window as unknown as { __streams: MediaStream[] }).__streams.length),
  ).toBe(1);
  await page.getByRole("button", { name: "Stop recording" }).click();
  await expect(page.getByText(/^Recorded /)).toBeVisible();
  expect(await liveStreams(page)).toBe(0);
});

test("leaving while the microphone opens releases it when it arrives", async ({ signedIn: page }) => {
  await slowMicrophone(page, 800);
  await page.goto("/admin#/playground?api=transcription");
  await page.getByRole("radio", { name: "Record" }).click();
  await page.getByRole("button", { name: "Start recording" }).click();
  await page.getByRole("navigation", { name: "Sections" }).getByRole("link", { name: "Overview" }).click();
  await expect(page.getByRole("heading", { name: "Overview" })).toBeVisible();
  await expect
    .poll(() => page.evaluate(() => (window as unknown as { __streams: MediaStream[] }).__streams.length))
    .toBe(1);
  expect(await liveStreams(page)).toBe(0);
});
