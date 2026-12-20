import { describe, expect, it } from "vitest";

import { canDrop } from "./drag.js";
import { TRASH, type FolderNode, type Location, type NodeId, type VaultNode } from "./model.js";

function folder(id: NodeId, parent: NodeId | null): FolderNode {
  return { kind: "folder", id, parent, name: id, modified: 0 };
}

const nodes: readonly VaultNode[] = [
  folder("trips", null),
  folder("rome", "trips"),
  folder("venice", "rome"),
  folder("work", null),
  {
    kind: "file",
    id: "beach",
    parent: "trips",
    name: "beach.jpg",
    modified: 0,
    size: 1,
    mime: "",
    taken: null,
  },
];

describe("canDrop", () => {
  it.each<[string, NodeId[], Location, boolean]>([
    ["a folder onto another folder", ["rome"], "work", true],
    ["a file onto a folder", ["beach"], "work", true],
    ["a folder onto itself", ["rome"], "rome", false],
    ["a folder into its child", ["trips"], "rome", false],
    ["a folder into a grandchild", ["trips"], "venice", false],
    ["items onto the folder they are in", ["beach"], "trips", false],
    ["items partly from elsewhere onto a folder", ["beach", "venice"], "trips", true],
    ["a nested folder onto the vault root", ["rome"], null, true],
    ["a top folder onto the vault root", ["work"], null, false],
    ["anything onto the Trash", ["trips"], TRASH, true],
    ["onto a file", ["rome"], "beach", false],
    ["onto an unknown folder", ["rome"], "gone", false],
    ["nothing", [], "work", false],
  ])("%s: %s", (_case: string, moving: NodeId[], target: Location, expected: boolean) => {
    expect(canDrop({ nodes, moving: new Set(moving), target })).toBe(expected);
  });
});
