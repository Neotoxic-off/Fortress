import { describe, expect, it } from "vitest";

import {
  deleteLabel,
  deleteQuestion,
  emptyCopy,
  locationHeading,
  moveTitle,
  selectionLabel,
  visibleItems,
  type EmptyCopy,
  type Heading,
  type HeadingView,
  type ItemsView,
} from "./browser.js";
import { indexById, type FileNode, type FolderNode, type NodeId, type VaultNode } from "./model.js";

const NOW = 1_000_000_000;

function folder(id: NodeId, parent: NodeId | null, name: string): FolderNode {
  return { kind: "folder", id, parent, name, modified: NOW };
}

function file(id: NodeId, parent: NodeId | null, name: string): FileNode {
  const mime = name.endsWith(".jpg") ? "image/jpeg" : "text/plain";
  return { kind: "file", id, parent, name, modified: NOW, size: 1000, mime };
}

const trips = folder("trips", null, "Trips");
const rome = folder("rome", "trips", "Rome");
const beach = file("beach", null, "beach.jpg");
const notes = file("notes", "rome", "notes.txt");
const nodes: readonly VaultNode[] = [trips, rome, beach, notes];
const byId = indexById(nodes);

describe("visibleItems", () => {
  it.each<[string, ItemsView, readonly NodeId[]]>([
    ["the root's children", { nodes, location: null, query: "" }, ["trips", "beach"]],
    ["a folder's children", { nodes, location: "rome", query: "" }, ["notes"]],
    [
      "search matches across the vault",
      { nodes, location: "rome", query: " o " },
      ["rome", "notes"],
    ],
  ])("lists %s", (_case: string, view: ItemsView, expected: readonly NodeId[]) => {
    expect(visibleItems(view).map((node: VaultNode) => node.id)).toEqual(expected);
  });
});

describe("locationHeading", () => {
  it.each<[string, HeadingView, Heading]>([
    [
      "the root",
      { location: null, query: "", items: [], byId },
      { name: "Fortress", detail: "Empty" },
    ],
    [
      "a top folder",
      { location: "trips", query: "", items: [rome], byId },
      { name: "Trips", detail: "Fortress · 1 item" },
    ],
    [
      "a nested folder",
      { location: "rome", query: "", items: [notes], byId },
      { name: "Rome", detail: "Fortress › Trips · 1 item · 1.0 KB" },
    ],
    [
      "a search",
      { location: null, query: " be ", items: [beach, notes], byId },
      { name: "Search", detail: "2 results for “be”" },
    ],
  ])("names %s", (_case: string, view: HeadingView, expected: Heading) => {
    expect(locationHeading(view)).toEqual(expected);
  });
});

describe("emptyCopy", () => {
  it.each<[string, string, EmptyCopy]>([
    [
      "a folder",
      "",
      {
        title: "This folder is empty",
        detail: "Drop files and folders here, or use Import. Originals are moved into the vault.",
      },
    ],
    ["a search", " cat ", { title: "No results", detail: "Nothing in your vault matches “cat”." }],
  ])("explains %s", (_case: string, query: string, expected: EmptyCopy) => {
    expect(emptyCopy(query)).toEqual(expected);
  });
});

describe("item action copy", () => {
  it.each<[readonly VaultNode[], string]>([
    [[beach], "Delete “beach.jpg”?"],
    [[beach, notes], "Delete 2 items?"],
  ])("asks before deleting %#", (selected: readonly VaultNode[], expected: string) => {
    expect(deleteQuestion(selected)).toBe(expected);
  });

  it.each<[readonly VaultNode[], string]>([
    [[trips], "Move “Trips”"],
    [[trips, beach, notes], "Move 3 Items"],
  ])("titles the move dialog %#", (selected: readonly VaultNode[], expected: string) => {
    expect(moveTitle(selected)).toBe(expected);
  });

  it.each([
    [1, "Delete"],
    [3, "Delete 3 Items"],
  ])("labels delete for %s items as %s", (count: number, expected: string) => {
    expect(deleteLabel(count)).toBe(expected);
  });

  it.each([
    [1, "1 item selected"],
    [1284, "1,284 items selected"],
  ])("counts %s selected items as %s", (count: number, expected: string) => {
    expect(selectionLabel(count)).toBe(expected);
  });
});
