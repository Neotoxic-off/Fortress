import { describe, expect, it } from "vitest";

import { indexById, type FolderNode, type Location, type NodeId } from "./model.js";
import { navEntries, storageSummary, type NavEntry } from "./sidebar.js";

function folder(id: NodeId, parent: NodeId | null, name: string): FolderNode {
  return { kind: "folder", id, parent, name, modified: 0 };
}

const nodes = [folder("trips", null, "Trips"), folder("rome", "trips", "Rome")];
const root: NavEntry = { label: "Fortress", icon: "all", target: null, depth: 0 };
const trips: NavEntry = { label: "Trips", icon: "folder", target: "trips", depth: 1 };
const rome: NavEntry = { label: "Rome", icon: "folder", target: "rome", depth: 2 };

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
    ["the vault root first, folders closed, at the root", null, [root, trips]],
    ["the folders down to a nested one", "rome", [root, trips, rome]],
  ])("lists %s", (_case: string, location: Location, expected: NavEntry[]) => {
    const view = { nodes, byId: indexById(nodes), location, searching: false };
    expect(navEntries(view)).toEqual(expected);
  });
});
