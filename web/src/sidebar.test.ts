import { describe, expect, it } from "vitest";

import { indexById, type FolderNode, type Location, type NodeId, type VaultNode } from "./model.js";
import { navEntries, rowLocation, storageSummary, type NavEntry } from "./sidebar.js";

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
    [12_400_000_000, 1284, "12.4 GB encrypted · 1,284 items"],
    [0, 0, "0 bytes encrypted · 0 items"],
    [500, 1, "500 bytes encrypted · 1 item"],
  ])("describes %s bytes in %s items as %s", (bytes: number, items: number, expected: string) => {
    expect(storageSummary(bytes, items)).toBe(expected);
  });
});

describe("navEntries", () => {
  it.each<[string, Location, NavEntry[]]>([
    ["the vault root, folders closed, then the Trash", null, [root, trips, trash]],
    ["the folders down to a nested one", "rome", [root, trips, rome, trash]],
  ])("lists %s", (_case: string, location: Location, expected: NavEntry[]) => {
    const view = { nodes, byId: indexById(nodes), location, searching: false };
    expect(navEntries(view)).toEqual(expected);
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
