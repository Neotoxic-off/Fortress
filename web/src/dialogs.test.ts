import { describe, expect, it } from "vitest";

import { alreadyInside } from "./dialogs.js";
import type { NodeId, VaultNode } from "./model.js";

const nodes: readonly VaultNode[] = [
  { kind: "folder", id: "trips", parent: null, name: "Trips", modified: 0 },
  { kind: "folder", id: "work", parent: null, name: "Work", modified: 0 },
  { kind: "folder", id: "rome", parent: "trips", name: "Rome", modified: 0 },
];

describe("alreadyInside", () => {
  it.each<[string, readonly NodeId[], NodeId | null, boolean]>([
    ["every item already in the root", ["trips", "work"], null, true],
    ["an item already in the target folder", ["rome"], "trips", true],
    ["an item outside the target", ["rome"], null, false],
    ["a mix of inside and outside", ["rome", "work"], "trips", false],
    ["nothing to move", [], "trips", true],
  ])(
    "is right for %s",
    (_case: string, moving: readonly NodeId[], target: NodeId | null, expected: boolean) => {
      expect(alreadyInside(nodes, new Set(moving), target)).toBe(expected);
    },
  );
});
