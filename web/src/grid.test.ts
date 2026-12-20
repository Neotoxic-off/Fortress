import { describe, expect, it } from "vitest";

import { nameStemLength, tileMeta } from "./grid.js";
import type { VaultNode } from "./model.js";

const folder: VaultNode = { kind: "folder", id: "f", parent: null, name: "Trips", modified: 0 };
const file: VaultNode = {
  kind: "file",
  id: "a",
  parent: null,
  name: "beach.jpg",
  modified: 0,
  size: 2_400_000,
  mime: "image/jpeg",
};

describe("tileMeta", () => {
  it.each<[string, VaultNode, number, string]>([
    ["an empty folder", folder, 0, "Empty"],
    ["a folder with one item", folder, 1, "1 item"],
    ["a folder with many items", folder, 1284, "1,284 items"],
    ["a file", file, 0, "2.4 MB"],
  ])("describes %s", (_case: string, node: VaultNode, childCount: number, expected: string) => {
    expect(tileMeta(node, childCount)).toBe(expected);
  });
});

describe("nameStemLength", () => {
  it.each([
    ["report.pdf", true, 6],
    ["archive.tar.gz", true, 11],
    ["README", true, 6],
    [".env", true, 4],
    ["trailing.", true, 9],
    ["v1.2 drafts", false, 11],
    ["", true, 0],
  ])(
    "preselects the stem of %s (file: %s) up to %s",
    (name: string, isFile: boolean, expected: number) => {
      expect(nameStemLength(name, isFile)).toBe(expected);
    },
  );
});
