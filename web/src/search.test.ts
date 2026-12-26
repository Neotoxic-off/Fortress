import { describe, expect, it } from "vitest";

import type { FileNode, FolderNode, VaultNode } from "./model.js";
import { hasFilter, searchNodes, toggleFilter } from "./search.js";

const JANUARY_2024: number = new Date(2024, 0, 15).getTime() / 1000;
const JUNE_2024: number = new Date(2024, 5, 15).getTime() / 1000;

function file(name: string, mime: string, modified: number): FileNode {
  return { id: name, parent: null, name, modified, kind: "file", size: 1, mime, taken: null };
}

const REPORTS: FolderNode = {
  id: "folder",
  parent: null,
  name: "Annual Reports",
  modified: JUNE_2024,
  kind: "folder",
};

const NODES: readonly VaultNode[] = [
  file("report 2024.pdf", "application/pdf", JANUARY_2024),
  {
    ...file("beach.jpg", "image/jpeg", JUNE_2024),
    marks: { starred: true, tags: ["Summer Trip"], color: null },
  },
  file("trip notes.txt", "text/plain", JUNE_2024),
  REPORTS,
];

describe("searchNodes", () => {
  it.each<[string, string[]]>([
    ["", []],
    ["   ", []],
    ['""', []],
    ["REPORT", ["Annual Reports", "report 2024.pdf"]],
    ["2024 report", ["report 2024.pdf"]],
    ['"trip notes"', ["trip notes.txt"]],
    ['"notes trip"', []],
    ["report -annual", ["report 2024.pdf"]],
    ["type:photo", ["beach.jpg"]],
    ["TYPE:Folder", ["Annual Reports"]],
    ["type:document", ["report 2024.pdf", "trip notes.txt"]],
    ["-type:folder report", ["report 2024.pdf"]],
    ["is:starred", ["beach.jpg"]],
    ['tag:"summer trip"', ["beach.jpg"]],
    ["before:2024-02", ["report 2024.pdf"]],
    ["after:2024-06-15", ["Annual Reports", "beach.jpg", "trip notes.txt"]],
    ["after:2025", []],
    // Not a filter Fortress knows: looked for as it is written.
    ["type:toString", []],
    ["constructor:x", []],
    ["before:soon", []],
  ])("finds what %j asks for", (query: string, expected: string[]) => {
    const found: string[] = searchNodes(NODES, query).map((node: VaultNode) => node.name);

    expect(found).toEqual(expected);
  });

  it("looks for a colon that is part of a name", () => {
    const odd: FileNode = file("ratio 16:9.txt", "text/plain", JUNE_2024);

    expect(searchNodes([odd], "ratio:9")).toEqual([]);
    expect(searchNodes([odd], "16:9")).toEqual([odd]);
  });
});

describe("toggleFilter", () => {
  it("adds a word, then takes it off", () => {
    const added: string = toggleFilter("beach", "type:photo");

    expect(added).toBe("beach type:photo");
    expect(hasFilter(added, "type:photo")).toBe(true);
    expect(toggleFilter(added, "type:photo")).toBe("beach");
  });
});
