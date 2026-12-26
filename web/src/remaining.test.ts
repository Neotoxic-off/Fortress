import { describe, expect, it } from "vitest";

import { RemainingTime, remainingText } from "./remaining.js";

describe("RemainingTime", () => {
  it("tells nothing before two seconds, then goes by the speed so far", () => {
    const remaining: RemainingTime = new RemainingTime();
    const estimates: (number | null)[] = [
      remaining.record(0, 0, 1000),
      remaining.record(1_999, 100, 1000),
      remaining.record(2_000, 100, 1000),
    ];
    expect(estimates).toEqual([null, null, 18_000]);
  });

  it("follows the speed of the last fifteen seconds", () => {
    const remaining: RemainingTime = new RemainingTime();
    for (let second: number = 0; second <= 15; second += 1)
      remaining.record(second * 1_000, second * 100, 10_000);
    let estimate: number | null = null;
    for (let second: number = 16; second <= 30; second += 1)
      estimate = remaining.record(second * 1_000, 1_500 + (second - 15) * 10, 10_000);
    expect(estimate).toBe(835_000);
  });

  it.each<[string, number, number]>([
    ["a pause", 10_000, 300],
    ["another job", 3_000, 10],
  ])("starts over after %s", (_case: string, at: number, done: number) => {
    const remaining: RemainingTime = new RemainingTime();
    remaining.record(0, 0, 1000);
    remaining.record(2_000, 200, 1000);
    expect(remaining.record(at, done, 1000)).toBeNull();
  });

  it.each<[string, number]>([
    ["nothing moves", 0],
    ["everything is done", 1000],
  ])("tells nothing when %s", (_case: string, done: number) => {
    const remaining: RemainingTime = new RemainingTime();
    remaining.record(0, 0, 1000);
    expect(remaining.record(3_000, done, 1000)).toBeNull();
  });
});

describe("remainingText", () => {
  it.each<[number | null, string]>([
    [null, ""],
    [0, "A few seconds left"],
    [9_999, "A few seconds left"],
    [10_000, "About 10 seconds left"],
    [41_000, "About 50 seconds left"],
    [50_001, "About 1 minute left"],
    [150_000, "About 3 minutes left"],
    [3_569_999, "About 59 minutes left"],
    [3_570_000, "About 1 hour left"],
    [7_200_000, "About 2 hours left"],
  ])("tells %s ms as %j", (milliseconds: number | null, expected: string) => {
    expect(remainingText(milliseconds)).toBe(expected);
  });
});
