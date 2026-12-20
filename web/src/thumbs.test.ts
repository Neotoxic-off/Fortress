import { describe, expect, it } from "vitest";

import { fitWithin, frameTime, type Size } from "./thumbs.js";

describe("frameTime", () => {
  it.each([
    [10, 1],
    [2, 1],
    [1, 0.5],
    [0, 0],
    [Number.POSITIVE_INFINITY, 1],
    [Number.NaN, 1],
  ])("seeks a video lasting %s s to %s s", (duration: number, expected: number) => {
    expect(frameTime(duration)).toBe(expected);
  });
});

describe("fitWithin", () => {
  it.each<[Size, Size]>([
    [
      { width: 1920, height: 1080 },
      { width: 480, height: 270 },
    ],
    [
      { width: 1080, height: 1920 },
      { width: 270, height: 480 },
    ],
    [
      { width: 480, height: 480 },
      { width: 480, height: 480 },
    ],
    [
      { width: 320, height: 200 },
      { width: 320, height: 200 },
    ],
    [
      { width: 4000, height: 1 },
      { width: 480, height: 1 },
    ],
  ])("fits %o into %o", (size: Size, expected: Size) => {
    expect(fitWithin(size, 480)).toEqual(expected);
  });
});
