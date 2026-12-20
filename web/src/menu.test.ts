import { describe, expect, it } from "vitest";

import { clampToViewport, nextIndex, startsDangerGroup, type MenuItem } from "./menu.js";

const run = (): void => undefined;
const safe: MenuItem = { label: "Open", icon: "open", run };
const danger: MenuItem = { label: "Delete", icon: "trash", run, danger: true };

describe("clampToViewport", () => {
  it.each([
    [100, 200, 1000, 100],
    [900, 200, 1000, 792],
    [0, 200, 1000, 8],
    [-50, 200, 1000, 8],
    [100, 2000, 1000, 8],
  ])(
    "places a %s px start of a %s px menu in a %s px viewport at %s px",
    (start: number, size: number, viewport: number, expected: number) => {
      expect(clampToViewport(start, size, viewport)).toBe(expected);
    },
  );
});

describe("nextIndex", () => {
  it.each([
    [0, 1, 3, 1],
    [2, 1, 3, 0],
    [0, -1, 3, 2],
    [-1, 1, 3, 0],
    [-1, -1, 3, 2],
    [-1, 1, 0, -1],
  ])(
    "moves from %s by %s among %s items to %s",
    (current: number, step: number, length: number, expected: number) => {
      expect(nextIndex(current, step, length)).toBe(expected);
    },
  );
});

describe("startsDangerGroup", () => {
  it.each<[string, readonly MenuItem[], number, boolean]>([
    ["the first danger item after safe ones", [safe, danger], 1, true],
    ["a safe item", [safe, danger], 0, false],
    ["a danger item at the top", [danger, safe], 0, false],
    ["a second danger item in a row", [safe, danger, danger], 2, false],
    ["an index past the end", [safe], 4, false],
  ])(
    "is %s for %s",
    (_case: string, items: readonly MenuItem[], index: number, expected: boolean) => {
      expect(startsDangerGroup(items, index)).toBe(expected);
    },
  );
});
