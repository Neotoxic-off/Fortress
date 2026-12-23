import { describe, expect, it } from "vitest";

import {
  groupByParent,
  type FileNode,
  type FolderNode,
  type NodeId,
  type VaultNode,
} from "./model.js";
import {
  ariaSort,
  nextSort,
  previewableFiles,
  sortKeyNamed,
  sortNodes,
  type SortKey,
  type SortOrder,
} from "./sort.js";

function folder(name: string, modified: number): FolderNode {
  return { kind: "folder", id: name, parent: null, name, modified };
}

function file(name: string, size: number, modified: number, mime: string): FileNode {
  return { kind: "file", id: name, parent: null, name, modified, size, mime, taken: null };
}

const photos: FolderNode = folder("Photos", 30);
const archive: FolderNode = folder("archive", 10);
const beach: FileNode = file("beach.jpg", 3000, 20, "image/jpeg");
const notes: FileNode = file("notes.txt", 10, 40, "text/plain");
const report: FileNode = file("report 10.pdf", 500, 5, "application/pdf");
const report2: FileNode = file("report 2.pdf", 500, 5, "application/pdf");
const nodes: readonly VaultNode[] = [notes, photos, report, beach, archive, report2];

function names(order: SortOrder): NodeId[] {
  return sortNodes(nodes, order).map((node: VaultNode) => node.name);
}

describe("sortNodes", () => {
  it.each<[SortKey, "ascending" | "descending", string[]]>([
    [
      "name",
      "ascending",
      ["archive", "Photos", "beach.jpg", "notes.txt", "report 2.pdf", "report 10.pdf"],
    ],
    [
      "name",
      "descending",
      ["Photos", "archive", "report 10.pdf", "report 2.pdf", "notes.txt", "beach.jpg"],
    ],
    [
      "modified",
      "ascending",
      ["archive", "Photos", "report 2.pdf", "report 10.pdf", "beach.jpg", "notes.txt"],
    ],
    [
      "modified",
      "descending",
      ["Photos", "archive", "notes.txt", "beach.jpg", "report 2.pdf", "report 10.pdf"],
    ],
    [
      "size",
      "ascending",
      ["archive", "Photos", "notes.txt", "report 2.pdf", "report 10.pdf", "beach.jpg"],
    ],
    [
      "size",
      "descending",
      ["archive", "Photos", "beach.jpg", "report 2.pdf", "report 10.pdf", "notes.txt"],
    ],
    [
      "kind",
      "ascending",
      ["archive", "Photos", "beach.jpg", "report 2.pdf", "report 10.pdf", "notes.txt"],
    ],
    [
      "kind",
      "descending",
      ["archive", "Photos", "notes.txt", "report 2.pdf", "report 10.pdf", "beach.jpg"],
    ],
  ])(
    "by %s %s puts folders first and breaks ties by name",
    (key: SortKey, direction: "ascending" | "descending", expected: string[]) => {
      expect(names({ key, direction })).toEqual(expected);
    },
  );

  it("leaves its input in place", () => {
    const input: FileNode[] = [notes, beach];

    sortNodes(input, { key: "name", direction: "ascending" });

    expect(input).toEqual([notes, beach]);
  });
});

describe("nextSort", () => {
  it.each<[string, SortOrder, SortKey, SortOrder]>([
    [
      "flips the sorted column",
      { key: "size", direction: "ascending" },
      "size",
      { key: "size", direction: "descending" },
    ],
    [
      "flips it back",
      { key: "size", direction: "descending" },
      "size",
      { key: "size", direction: "ascending" },
    ],
    [
      "starts another column ascending",
      { key: "size", direction: "descending" },
      "name",
      { key: "name", direction: "ascending" },
    ],
  ])("%s", (_case: string, current: SortOrder, key: SortKey, expected: SortOrder) => {
    expect(nextSort(current, key)).toEqual(expected);
  });
});

describe("ariaSort", () => {
  it.each<[SortKey, string]>([
    ["modified", "descending"],
    ["name", "none"],
  ])("marks the %s column %s", (key: SortKey, expected: string) => {
    expect(ariaSort({ key: "modified", direction: "descending" }, key)).toBe(expected);
  });
});

describe("previewableFiles", () => {
  const inside: readonly VaultNode[] = [
    { ...beach, id: "b", name: "b.jpg", parent: "Photos" },
    { ...beach, id: "a", name: "a.jpg", parent: "Photos" },
    { ...file("app.exe", 1, 1, "application/x-msdownload"), parent: "Photos" },
    { ...folder("Rome", 1), parent: "Photos" },
    { ...beach, id: "r", name: "r.jpg", parent: "Rome" },
  ];
  const order: SortOrder = { key: "name", direction: "ascending" };

  it("opens folders in their order and leaves out what has no preview", () => {
    const files: FileNode[] = previewableFiles([notes, photos], groupByParent(inside), order);

    expect(files.map((found: FileNode) => found.id)).toEqual(["notes.txt", "r", "a", "b"]);
  });

  it("gives nothing for an empty folder", () => {
    expect(previewableFiles([archive], groupByParent(inside), order)).toEqual([]);
  });
});

describe("sortKeyNamed", () => {
  it.each<[string | undefined, SortKey | undefined]>([
    ["kind", "kind"],
    ["modified", "modified"],
    ["Kind", undefined],
    ["", undefined],
    [undefined, undefined],
  ])("reads %s as %s", (name: string | undefined, expected: SortKey | undefined) => {
    expect(sortKeyNamed(name)).toBe(expected);
  });
});
