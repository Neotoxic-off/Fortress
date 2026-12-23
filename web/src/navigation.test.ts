import { describe, expect, it } from "vitest";

import { EMPTY_SELECTION, selectOnly, type Selection } from "./model.js";
import {
  columnCount,
  keyMove,
  selectionAfterKey,
  targetIndex,
  verticalNeighbor,
  type KeyMove,
  type NavigationRequest,
  type TilePosition,
} from "./navigation.js";

/** 10 items in rows of 4: 0-3, 4-7, 8-9. */
function grid(key: string, index: number): NavigationRequest {
  return { key, index, length: 10, columns: 4, list: false };
}

function list(key: string, index: number): NavigationRequest {
  return { key, index, length: 10, columns: 1, list: true };
}

describe("columnCount", () => {
  it.each<[string, number[], number]>([
    ["counts the first row", [0, 0, 0, 120, 120], 3],
    ["counts one full row", [0, 0, 0], 3],
    ["counts one item per row", [0, 120, 240], 1],
    ["is 1 for nothing", [], 1],
  ])("%s", (_case: string, tops: number[], expected: number) => {
    expect(columnCount(tops)).toBe(expected);
  });
});

describe("targetIndex", () => {
  it.each<[string, NavigationRequest, number | null]>([
    ["right moves to the next item", grid("ArrowRight", 2), 3],
    ["right wraps to the next row", grid("ArrowRight", 3), 4],
    ["right stops at the last item", grid("ArrowRight", 9), 9],
    ["left stops at the first item", grid("ArrowLeft", 0), 0],
    ["left moves back", grid("ArrowLeft", 5), 4],
    ["down moves a row", grid("ArrowDown", 1), 5],
    ["down into a short row lands on its last item", grid("ArrowDown", 7), 9],
    ["down on the last row stays", grid("ArrowDown", 9), 9],
    ["up moves a row", grid("ArrowUp", 9), 5],
    ["up on the first row stays", grid("ArrowUp", 2), 2],
    ["home goes to the first item", grid("Home", 6), 0],
    ["end goes to the last item", grid("End", 2), 9],
    ["a key with no active item starts at the first", grid("ArrowDown", -1), 0],
    ["end with no active item goes to the last", grid("End", -1), 9],
    ["another key does nothing", grid("a", 2), null],
    ["the list moves down one row", list("ArrowDown", 2), 3],
    ["the list moves up one row", list("ArrowUp", 2), 1],
    ["the list ignores left", list("ArrowLeft", 2), null],
    ["the list ignores right", list("ArrowRight", 2), null],
    ["nothing listed does nothing", { ...grid("Home", -1), length: 0 }, null],
    ["an index past the end counts from the last", grid("ArrowLeft", 40), 8],
  ])("%s", (_case: string, request: NavigationRequest, expected: number | null) => {
    expect(targetIndex(request)).toBe(expected);
  });
});

/**
 * Two sections in rows of 3: 0-1 alone in the first (December), then 2-4 and 5 (November).
 * Columns sit at left 0, 100 and 200.
 */
const SECTIONS: readonly TilePosition[] = [
  { top: 40, left: 0 },
  { top: 40, left: 100 },
  { top: 240, left: 0 },
  { top: 240, left: 100 },
  { top: 240, left: 200 },
  { top: 400, left: 0 },
];

describe("verticalNeighbor", () => {
  it.each<[string, number, boolean, number]>([
    ["down into the next section, same column", 1, true, 3],
    ["down into a shorter row, to the closest column", 4, true, 5],
    ["up into a shorter row, to the closest column", 4, false, 1],
    ["up from the first row, nowhere", 0, false, 0],
    ["down from the last row, nowhere", 5, true, 5],
    ["from an index out of range, nowhere", 9, true, 9],
  ])("moves %s", (_case: string, index: number, down: boolean, expected: number) => {
    expect(verticalNeighbor(SECTIONS, index, down)).toBe(expected);
  });
});

describe("keyMove", () => {
  it.each<[string, boolean, boolean, boolean, KeyMove]>([
    ["a plain arrow selects", false, false, false, "select"],
    ["Shift extends", false, false, true, "extend"],
    ["Ctrl moves the focus only", true, false, false, "focus"],
    ["Cmd moves the focus only", false, true, false, "focus"],
    ["Ctrl+Shift extends", true, false, true, "extend"],
  ])(
    "%s",
    (_case: string, ctrlKey: boolean, metaKey: boolean, shiftKey: boolean, move: KeyMove) => {
      expect(keyMove({ ctrlKey, metaKey, shiftKey })).toBe(move);
    },
  );
});

describe("selectionAfterKey", () => {
  const order: string[] = ["a", "b", "c", "d"];
  const selection: Selection = { ids: new Set(["b", "d"]), anchor: "b" };

  it.each<[string, KeyMove, Selection, string, string[], string | null]>([
    ["a plain move selects only the target", "select", selection, "c", ["c"], "c"],
    ["Shift selects from the anchor to the target", "extend", selection, "c", ["b", "c"], "b"],
    ["Shift extends backwards", "extend", selectOnly("c"), "a", ["a", "b", "c"], "c"],
    ["Shift without an anchor selects the target", "extend", EMPTY_SELECTION, "a", ["a"], "a"],
    ["Ctrl keeps the selection", "focus", selection, "c", ["b", "d"], "b"],
  ])(
    "%s",
    (
      _case: string,
      move: KeyMove,
      from: Selection,
      target: string,
      ids: string[],
      anchor: string | null,
    ) => {
      const next: Selection = selectionAfterKey({ selection: from, order, target, move });

      expect([[...next.ids].sort(), next.anchor]).toEqual([ids, anchor]);
    },
  );
});
