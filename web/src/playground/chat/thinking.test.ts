import { describe, expect, it } from "vitest";
import { thinkSplitter } from "./thinking";

/** Feeds deltas through a splitter and joins what came out. */
function run(deltas: string[]) {
  const split = thinkSplitter();
  let thinking = "";
  let answer = "";
  const steps = deltas.map((d) => {
    const out = split(d);
    thinking += out.thinking;
    answer += out.answer;
    return out;
  });
  return { thinking, answer, steps };
}

describe("thinkSplitter", () => {
  it("passes plain answers straight through", () => {
    expect(run(["Hel", "lo"])).toMatchObject({ thinking: "", answer: "Hello" });
  });

  it("splits a leading think block, even with its tags cut across chunks", () => {
    const { thinking, answer, steps } = run([
      "<thi",
      "nk>Pondering",
      " the question</th",
      "ink>The answer ",
      "is 42.",
    ]);
    expect(thinking).toBe("Pondering the question");
    expect(answer).toBe("The answer is 42.");
    // Nothing that might be a tag is shown early.
    expect(steps[0]).toEqual({ thinking: "", answer: "" });
    expect(steps[2]?.thinking).toBe(" the question");
  });

  it("allows whitespace before the block and trims it after", () => {
    expect(run(["\n <think>a</think>\n\nb"])).toMatchObject({ thinking: "a", answer: "b" });
  });

  it("keeps an unfinished block as thinking with no answer", () => {
    expect(run(["<think>still going"])).toMatchObject({ thinking: "still going", answer: "" });
  });

  it("treats a think tag that isn't leading as answer text", () => {
    expect(run(["Use <think> tags", " like this"])).toMatchObject({
      thinking: "",
      answer: "Use <think> tags like this",
    });
  });

  it("releases a held-back '<' once it can't be a tag", () => {
    const { answer, steps } = run(["<", "3 is a heart"]);
    expect(steps[0]?.answer).toBe("");
    expect(answer).toBe("<3 is a heart");
  });
});
