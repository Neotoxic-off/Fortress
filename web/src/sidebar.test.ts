import { describe, expect, it } from "vitest";

import {
  indexById,
  type FileNode,
  type FolderNode,
  type Location,
  type NodeId,
  type VaultNode,
} from "./model.js";
import type { SharedFolder } from "./schema.js";
import {
  libraryEntries,
  navEntries,
  type NavEntry,
  rowLocation,
  type SharedEntry,
  sharedEntries,
  type SidebarView,
  storageSummary,
} from "./sidebar.js";
import type { Space } from "./space.js";

function folder(id: NodeId, parent: NodeId | null, name: string): FolderNode {
  return { kind: "folder", id, parent, name, modified: 0 };
}

const nodes: readonly VaultNode[] = [
  folder("trips", null, "Trips"),
  folder("rome", "trips", "Rome"),
  { ...folder("old", null, "Old"), trashedAt: 9 },
  folder("inside", "old", "Inside"),
];
const root: NavEntry = { label: "Fortress", icon: "all", target: null, depth: 0 };
const trips: NavEntry = { label: "Trips", icon: "folder", target: "trips", depth: 1 };
const rome: NavEntry = { label: "Rome", icon: "folder", target: "rome", depth: 2 };
const trash: NavEntry = { label: "Trash", icon: "trash", target: "trash", depth: 0, count: 1 };

describe("storageSummary", () => {
  it.each([
    [12_400_000_000, 1284, "12.4 GB encrypted · 1,284 files"],
    [0, 0, "0 bytes encrypted · 0 files"],
    [500, 1, "500 bytes encrypted · 1 file"],
  ])("describes %s bytes in %s items as %s", (bytes: number, items: number, expected: string) => {
    expect(storageSummary(bytes, items)).toBe(expected);
  });
});

describe("navEntries", () => {
  it.each<[string, Location, NavEntry[]]>([
    ["the vault root, folders closed, then the Trash", null, [root, trips, trash]],
    ["the folders down to a nested one", "rome", [root, trips, rome, trash]],
  ])("lists %s", (_case: string, location: Location, expected: NavEntry[]) => {
    const view: SidebarView = { nodes, byId: indexById(nodes), location, searching: false };
    expect(navEntries(view)).toEqual(expected);
  });
});

describe("sharedEntries", () => {
  const family: SharedFolder = {
    id: "fam",
    name: "Family",
    state: "open",
    role: "editor",
    arrivals: 0,
    filesLeft: 0,
  };
  const lost: SharedFolder = { id: "lost", name: "Lost", state: "missing" };

  function rows(space: Space): unknown[] {
    return sharedEntries({
      nodes,
      byId: indexById(nodes),
      location: null,
      searching: false,
      folders: [family, lost],
      space,
    }).map((entry: SharedEntry) => [entry.label, entry.icon, entry.depth]);
  }

  it("lists the folders alone while the vault is on screen", () => {
    expect(rows(null)).toEqual([
      ["Family", "people", 0],
      ["Lost", "warning", 0],
    ]);
  });

  it("lists what is in the one on screen below it", () => {
    expect(rows("fam")).toEqual([
      ["Family", "people", 0],
      ["Trips", "folder", 1],
      ["Trash", "trash", 1],
      ["Lost", "warning", 0],
    ]);
  });
});

function file(id: NodeId, parent: NodeId | null, mime: string): FileNode {
  return { kind: "file", id, parent, name: id, modified: 0, size: 1, mime, taken: null };
}

describe("libraryEntries", () => {
  const photos: NavEntry = { label: "Photos", icon: "photos", target: "photos", depth: 0 };

  it.each<[string, readonly VaultNode[], NavEntry[]]>([
    ["Photos once the vault holds a photo", [...nodes, file("p", "trips", "image/png")], [photos]],
    ["Photos once the vault holds a video", [file("v", null, "video/mp4")], [photos]],
    ["nothing for other files", [file("t", null, "text/plain")], []],
    ["nothing for a photo in the Trash", [...nodes, file("p", "inside", "image/png")], []],
  ])("lists %s", (_case: string, vault: readonly VaultNode[], expected: NavEntry[]) => {
    expect(libraryEntries(vault)).toEqual(expected);
  });
});

describe("rowLocation", () => {
  it.each<[string | undefined, Location | undefined]>([
    ["", null],
    ["trash", "trash"],
    ["0123456789abcdef0123456789abcdef", "0123456789abcdef0123456789abcdef"],
    [undefined, undefined],
  ])("reads %o as %o", (value: string | undefined, expected: Location | undefined) => {
    expect(rowLocation(value)).toBe(expected);
  });
});
