import { describe, expect, it } from "vitest";

import type { Transfer } from "./schema.js";
import { TimeEstimate, progressLine, timeLeft } from "./syncprogress.js";

const TRANSFER: Transfer = { active: true, filesLeft: 2, bytesTotal: 1000, bytesLeft: 1000 };

type Step = readonly [now: number, change: Partial<Transfer>];

/** What the last of `steps` estimates. */
function estimate(steps: readonly Step[]): number | null | undefined {
  const time: TimeEstimate = new TimeEstimate();
  return steps.map(([now, change]: Step) => time.update({ ...TRANSFER, ...change }, now)).at(-1);
}

describe("TimeEstimate", () => {
  it.each<[string, readonly Step[], number | null]>([
    ["one look", [[0, {}]], null],
    [
      "too short a time",
      [
        [0, {}],
        [4, { bytesLeft: 900 }],
      ],
      null,
    ],
    [
      "a steady speed",
      [
        [0, {}],
        [6, { bytesLeft: 900 }],
      ],
      54,
    ],
    [
      "a speed that changed, by the last seconds only",
      [
        [0, {}],
        [10, { bytesLeft: 500 }],
        [40, { bytesLeft: 470 }],
      ],
      470,
    ],
    [
      "nothing that comes",
      [
        [0, {}],
        [30, {}],
      ],
      null,
    ],
    [
      "a transfer that stopped",
      [
        [0, {}],
        [6, { bytesLeft: 900, active: false }],
      ],
      null,
    ],
    [
      "more files to fetch",
      [
        [0, {}],
        [6, { bytesTotal: 2000, bytesLeft: 900 }],
      ],
      null,
    ],
    [
      "a file that starts again",
      [
        [0, { bytesLeft: 500 }],
        [6, { bytesLeft: 900 }],
      ],
      null,
    ],
    [
      "everything here",
      [
        [0, {}],
        [6, { bytesLeft: 0 }],
      ],
      null,
    ],
  ])("after %s", (_: string, steps: readonly Step[], expected: number | null) => {
    expect(estimate(steps)).toBe(expected);
  });
});

describe("timeLeft", () => {
  it.each<[number, string]>([
    [59, "less than a minute left"],
    [60, "about 1 minute left"],
    [61, "about 2 minutes left"],
    [5400, "about 90 minutes left"],
    [5401, "about 2 hours left"],
  ])("words %d seconds", (seconds: number, expected: string) => {
    expect(timeLeft(seconds)).toBe(expected);
  });
});

describe("progressLine", () => {
  it.each<[number | null, string]>([
    [null, "250 bytes of 1.0 KB"],
    [120, "250 bytes of 1.0 KB · about 2 minutes left"],
  ])("when %j seconds are left", (seconds: number | null, expected: string) => {
    expect(progressLine({ ...TRANSFER, bytesLeft: 750 }, seconds)).toBe(expected);
  });
});
