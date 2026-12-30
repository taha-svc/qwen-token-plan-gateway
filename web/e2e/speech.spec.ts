import { expect, test } from "./fixtures";

const playable = (page: import("@playwright/test").Page) =>
  page
    .getByRole("region", { name: "Clip" })
    .locator("audio")
    .evaluate(
      (a: HTMLAudioElement) =>
        new Promise<number>((resolve, reject) => {
          if (a.readyState >= 1) resolve(a.duration);
          a.onloadedmetadata = () => resolve(a.duration);
          a.onerror = () => reject(new Error(`can't play: ${a.error?.message}`));
        }),
    );

for (const format of ["mp3", "wav", "opus", "aac", "flac"]) {
  test(`synthesizes ${format}, plays it and downloads it`, async ({ signedIn: page }) => {
    await page.goto("/admin#/playground?api=speech");
    await page.getByRole("tabpanel").getByLabel("Format").selectOption(format);
    await page.getByRole("button", { name: "Synthesize" }).click();
    const result = page.getByRole("region", { name: "Result" });
    await expect(result.getByRole("status")).toContainText("done");
    await expect(result.getByRole("status")).toContainText("characters");
    // Chromium without proprietary codecs can't decode AAC; the file is still checked below.
    if (format !== "aac") expect(await playable(page)).toBeGreaterThan(0);

    const download = page.waitForEvent("download");
    await page.getByRole("region", { name: "Clip" }).getByRole("link", { name: "Download" }).click();
    expect((await download).suggestedFilename()).toBe(`speech.${format}`);
    await result.getByText("Request: POST /v1/audio/speech").click();
    await expect(result.locator("pre")).toContainText(`"response_format": "${format}"`);
  });
}

test("transcribe this clip hands the clip to Transcription", async ({ signedIn: page }) => {
  await page.goto("/admin#/playground?api=speech");
  await page.getByRole("button", { name: "Synthesize" }).click();
  await page.getByRole("link", { name: "Transcribe this clip" }).click();
  await expect(page).toHaveURL(/api=transcription&source=last/);
  await expect(page.getByRole("tab", { name: "Transcription" })).toHaveAttribute("aria-selected", "true");
  await expect(page.getByRole("radio", { name: "Last speech clip" })).toHaveAttribute("aria-checked", "true");
  await page.getByRole("button", { name: "Transcribe" }).click();
  await expect(page.getByRole("region", { name: "Result" })).toContainText("The quick brown fox");
});

test("an empty text is refused without a call", async ({ signedIn: page }) => {
  await page.goto("/admin#/playground?api=speech");
  await page.getByRole("tabpanel").getByLabel("Text").fill("  ");
  await page.getByRole("button", { name: "Synthesize" }).click();
  await expect(page.getByRole("region", { name: "Result" }).getByRole("alert")).toHaveText(
    "Enter some text.",
  );
});
