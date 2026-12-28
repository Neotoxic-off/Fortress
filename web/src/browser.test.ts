import { describe, expect, it } from "vitest";

import {
  deleteQuestion,
  dragLabel,
  emptyCopy,
  emptyTrashQuestion,
  exportQuestion,
  locationHeading,
  movedMessage,
  movedToTrashMessage,
  moveTitle,
  putBackMessage,
  selectionLabel,
  SHARED_EMPTY,
  visibleItems,
  type EmptyCopy,
  type Heading,
  type HeadingView,
  type ItemsView,
} from "./browser.js";
import {
  indexById,
  PHOTOS,
  TRASH,
  type FileNode,
  type FolderNode,
  type Location,
  type NodeId,
  type VaultNode,
} from "./model.js";

const NOW: number = 1_000_000_000;

function folder(id: NodeId, parent: NodeId | null, name: string): FolderNode {
  return { kind: "folder", id, parent, name, modified: NOW };
}

function file(id: NodeId, parent: NodeId | null, name: string): FileNode {
  const mime: string = name.endsWith(".jpg") ? "image/jpeg" : "text/plain";
  return { kind: "file", id, parent, name, modified: NOW, size: 1000, mime, taken: null };
}

const trips: FolderNode = folder("trips", null, "Trips");
const rome: FolderNode = folder("rome", "trips", "Rome");
const beach: FileNode = file("beach", null, "beach.jpg");
const notes: FileNode = file("notes", "rome", "notes.txt");
const old: FolderNode = { ...folder("old", null, "Old"), trashedAt: NOW };
const oldNote: FileNode = file("old-note", "old", "old notes.txt");
const bin: FileNode = { ...file("bin", "trips", "bonus.jpg"), trashedAt: NOW };
const nodes: readonly VaultNode[] = [trips, rome, beach, notes, old, oldNote, bin];
const byId: Map<NodeId, VaultNode> = indexById(nodes);

describe("visibleItems", () => {
  it.each<[string, ItemsView, readonly NodeId[]]>([
    ["the root's children", { nodes, location: null, query: "" }, ["trips", "beach"]],
    ["a folder's children", { nodes, location: "rome", query: "" }, ["notes"]],
    [
      "search matches across the vault, outside the Trash",
      { nodes, location: "rome", query: " o " },
      ["rome", "notes"],
    ],
    ["the trashed items in the Trash", { nodes, location: TRASH, query: "" }, ["old", "bin"]],
    ["search from the Trash, outside it", { nodes, location: TRASH, query: "bonus" }, []],
    ["the photos outside the Trash in Photos", { nodes, location: PHOTOS, query: "" }, ["beach"]],
    ["the photos named by a query in Photos", { nodes, location: PHOTOS, query: "BEA" }, ["beach"]],
    ["no folder or note in Photos", { nodes, location: PHOTOS, query: "o" }, []],
  ])("lists %s", (_case: string, view: ItemsView, expected: readonly NodeId[]) => {
    expect(visibleItems(view).map((node: VaultNode) => node.id)).toEqual(expected);
  });
});

describe("locationHeading", () => {
  it.each<[string, Omit<HeadingView, "root">, Heading]>([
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
    [
      "the Trash",
      { location: TRASH, query: "", items: [old, bin], byId },
      { name: "Trash", detail: "2 items · 1.0 KB" },
    ],
    [
      "Photos",
      { location: PHOTOS, query: "", items: [beach], byId },
      { name: "Photos", detail: "1 photo" },
    ],
    [
      "a query in Photos",
      { location: PHOTOS, query: " be ", items: [beach], byId },
      { name: "Photos", detail: "1 result for “be”" },
    ],
  ])("names %s", (_case: string, view: Omit<HeadingView, "root">, expected: Heading) => {
    expect(locationHeading({ ...view, root: "Fortress" })).toEqual(expected);
  });

  it("starts the path at the name of a shared folder", () => {
    const view: HeadingView = { location: "trips", query: "", items: [], byId, root: "Family" };
    expect(locationHeading(view).detail).toBe("Family · Empty");
  });
});

describe("emptyCopy", () => {
  it.each<[string, string, Location, EmptyCopy]>([
    [
      "a folder",
      "",
      "rome",
      {
        title: "This folder is empty",
        detail: "Drop files and folders here, or use Import. Originals are moved into the vault.",
        phoneDetail: "Use + to import files.",
      },
    ],
    [
      "the Trash",
      "",
      TRASH,
      {
        title: "The Trash is empty",
        detail: "Deleted items wait here until you delete them permanently.",
      },
    ],
    ["a search", " cat ", TRASH, { title: "No results", detail: "Nothing here matches “cat”." }],
    [
      "Photos",
      "",
      PHOTOS,
      {
        title: "No photos or videos",
        detail: "Photos and videos you import show up here, newest first.",
      },
    ],
    [
      "a query in Photos",
      "cat",
      PHOTOS,
      { title: "No results", detail: "No photo or video name matches “cat”." },
    ],
  ])("explains %s", (_case: string, query: string, location: Location, expected: EmptyCopy) => {
    expect(emptyCopy(query, location)).toEqual(expected);
  });
});

describe("emptyCopy of a shared folder", () => {
  it("says what the folder says when it is empty", () => {
    expect(emptyCopy("", null, SHARED_EMPTY)).toEqual(SHARED_EMPTY);
  });

  it("keeps the words of a search", () => {
    expect(emptyCopy("cat", null, SHARED_EMPTY).title).toBe("No results");
  });
});

describe("item action copy", () => {
  it.each<[readonly VaultNode[], string]>([
    [[beach], "Delete “beach.jpg” permanently?"],
    [[beach, notes], "Delete 2 items permanently?"],
  ])("asks before deleting for good %#", (selected: readonly VaultNode[], expected: string) => {
    expect(deleteQuestion(selected)).toBe(expected);
  });

  it.each<[readonly VaultNode[], string]>([
    [[beach], "Export “beach.jpg”?"],
    [[trips, beach], "Export 2 items?"],
  ])("asks before exporting %#", (selected: readonly VaultNode[], expected: string) => {
    expect(exportQuestion(selected)).toBe(expected);
  });

  it.each([
    [1, "Moved 1 item to Trash", "Put back 1 item", "Permanently delete 1 item in the Trash?"],
    [
      12,
      "Moved 12 items to Trash",
      "Put back 12 items",
      "Permanently delete 12 items in the Trash?",
    ],
  ])("names %s trashed items", (count: number, moved: string, back: string, question: string) => {
    expect([movedToTrashMessage(count), putBackMessage(count), emptyTrashQuestion(count)]).toEqual([
      moved,
      back,
      question,
    ]);
  });

  it.each<[readonly VaultNode[], string]>([
    [[trips], "Move “Trips”"],
    [[trips, beach, notes], "Move 3 Items"],
  ])("titles the move dialog %#", (selected: readonly VaultNode[], expected: string) => {
    expect(moveTitle(selected)).toBe(expected);
  });

  it.each([
    [1, "1 item selected"],
    [1284, "1,284 items selected"],
  ])("counts %s selected items as %s", (count: number, expected: string) => {
    expect(selectionLabel(count)).toBe(expected);
  });
});

describe("movedMessage", () => {
  it.each<[string, VaultNode[], string, string]>([
    ["names one item", [beach], "Trips", "Moved “beach.jpg” to “Trips”"],
    ["counts several items", [beach, notes], "Fortress", "Moved 2 items to “Fortress”"],
  ])("%s", (_case: string, moved: VaultNode[], folderName: string, expected: string) => {
    expect(movedMessage(moved, folderName)).toBe(expected);
  });
});

describe("dragLabel", () => {
  it.each<[string, VaultNode[], string]>([
    ["names one item", [trips], "Trips"],
    ["counts several items", [trips, beach, notes], "3 items"],
  ])("%s", (_case: string, dragged: VaultNode[], expected: string) => {
    expect(dragLabel(dragged)).toBe(expected);
  });
});
