import { describe, expect, it } from "vitest";

import {
  isMarkPage,
  locationTag,
  markedNodes,
  NO_MARKS,
  STARRED,
  tagLocation,
  tagsInUse,
  withMarks,
} from "./marks.js";
import type { FolderNode, Marks, VaultNode } from "./model.js";

function folder(id: string): FolderNode {
  return { id, parent: null, name: id, modified: 0, kind: "folder" };
}

const STAR: Marks = { ...NO_MARKS, starred: true, tags: ["Work"] };
const TAGS: Marks = { ...NO_MARKS, tags: ["Home", "Work"] };
const NODES: readonly VaultNode[] = withMarks(
  [folder("a"), folder("b"), folder("c")],
  new Map([
    ["a", STAR],
    ["b", TAGS],
  ]),
);

function ids(nodes: readonly VaultNode[]): string[] {
  return nodes.map((node: VaultNode) => node.id);
}

describe("marks", () => {
  it("shows the starred items and those of a tag", () => {
    expect(ids(markedNodes(NODES, STARRED))).toEqual(["a"]);
    expect(ids(markedNodes(NODES, tagLocation("Work")))).toEqual(["a", "b"]);
    expect(ids(markedNodes(NODES, tagLocation("Other")))).toEqual([]);
  });

  it("lists each tag once, in reading order", () => {
    expect(tagsInUse(NODES)).toEqual(["Home", "Work"]);
  });

  it("tells the pages of marks from folders", () => {
    expect([STARRED, tagLocation("a"), null, "trash", "photos"].map(isMarkPage)).toEqual([
      true,
      true,
      false,
      false,
      false,
    ]);
    expect(locationTag(tagLocation("tag:x"))).toBe("tag:x");
  });
});
