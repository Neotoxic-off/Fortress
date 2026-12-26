import { describe, expect, it } from "vitest";

import {
  shortcutName,
  type FileNode,
  type FolderNode,
  type NodeId,
  type VaultNode,
} from "./model.js";
import {
  foldText,
  MATCH_LIMIT,
  matchScore,
  PALETTE_SHORTCUT,
  type PaletteAction,
  paletteActions,
  paletteResults,
  type PaletteResults,
  type PaletteView,
  rankMatches,
  searchKey,
} from "./palette.js";

const NOW: number = 1_000_000_000;

function folder(id: NodeId, parent: NodeId | null, name: string): FolderNode {
  return { kind: "folder", id, parent, name, modified: NOW };
}

function file(id: NodeId, parent: NodeId | null, name: string): FileNode {
  return {
    kind: "file",
    id,
    parent,
    name,
    modified: NOW,
    size: 1,
    mime: "image/jpeg",
    taken: null,
  };
}

const travel: FolderNode = folder("travel", null, "Travel");
const iceland: FolderNode = folder("iceland", "travel", "Iceland 2026");
const geyser: FileNode = file("geyser", "iceland", "Geyser.jpg");
const summer: FolderNode = folder("summer", null, "Été à Nice");
const nodes: readonly VaultNode[] = [travel, iceland, geyser, summer];

function view(overrides: Partial<PaletteView> = {}): PaletteView {
  return {
    nodes,
    canExport: false,
    viewMode: "grid",
    hasPhotos: false,
    canEdit: true,
    root: "Fortress",
    ...overrides,
  };
}

function labels(actions: readonly PaletteAction[]): string[] {
  return actions.map((action: PaletteAction) => action.label);
}

const byName = (node: VaultNode): string => node.name;

describe("PALETTE_SHORTCUT", () => {
  it("is Ctrl+Space", () => {
    const press: {
      key: string;
      ctrlKey: boolean;
      metaKey: boolean;
      shiftKey: boolean;
      altKey: boolean;
    } = { key: " ", ctrlKey: true, metaKey: false, shiftKey: false, altKey: false };
    expect(shortcutName(press)).toBe(PALETTE_SHORTCUT);
  });
});

describe("foldText and searchKey", () => {
  it("lowercase and drop accents", () => {
    expect(foldText("Été À NICE")).toBe("ete a nice");
  });

  it("drop the spaces of a query", () => {
    expect(searchKey("  Ice land ")).toBe("iceland");
  });
});

describe("matchScore", () => {
  it("is null for an empty key", () => {
    expect(matchScore("", "iceland")).toBeNull();
  });

  it("is null when the letters are not all there in order", () => {
    expect(matchScore("ix", "iceland")).toBeNull();
    expect(matchScore("ci", "ic")).toBeNull();
  });

  it("matches a subsequence", () => {
    expect(matchScore("icd", "iceland")).not.toBeNull();
  });

  it("scores a word start above the same letters inside a word", () => {
    const start: number | null = matchScore("ice", "trip iceland");
    const inside: number | null = matchScore("ice", "notice");
    expect(start).toBeGreaterThan(inside ?? Infinity);
  });

  it("finds the word start after an earlier mid-word match", () => {
    expect(matchScore("ice", "picture iceland")).toBe(matchScore("ice", "iceland"));
  });
});

describe("rankMatches", () => {
  it("matches nothing for an empty query", () => {
    expect(rankMatches("  ", nodes, byName)).toEqual([]);
  });

  it("ignores accents and case", () => {
    expect(rankMatches("ETE", nodes, byName)).toEqual([summer]);
  });

  it("finds nothing when no name matches", () => {
    expect(rankMatches("zebra", nodes, byName)).toEqual([]);
  });

  it("puts the best match first", () => {
    expect(rankMatches("ice", nodes, byName)[0]).toBe(iceland);
  });

  it("breaks ties by name in natural order", () => {
    const tied: FileNode[] = [file("b", null, "photo 10.jpg"), file("a", null, "photo 2.jpg")];
    expect(rankMatches("photo", tied, byName).map(byName)).toEqual(["photo 2.jpg", "photo 10.jpg"]);
  });
});

describe("paletteActions", () => {
  it("always offers Back Up", () => {
    expect(labels(paletteActions(view()))).toContain("Back Up Vault…");
  });

  it("offers Export only when something is selected", () => {
    expect(labels(paletteActions(view()))).not.toContain("Export Selection…");
    expect(labels(paletteActions(view({ canExport: true })))).toContain("Export Selection…");
  });

  it("offers Photos only when the vault holds a photo or a video", () => {
    expect(labels(paletteActions(view()))).not.toContain("Photos");
    expect(labels(paletteActions(view({ hasPhotos: true })))[0]).toBe("Photos");
  });

  it("offers no change in a folder the user may only view", () => {
    expect(labels(paletteActions(view({ canEdit: false })))[0]).toBe("New Shared Folder…");
  });

  it("offers the view that is not on screen", () => {
    expect(labels(paletteActions(view()))).toContain("Switch to List");
    expect(labels(paletteActions(view({ viewMode: "list" })))).toContain("Switch to Grid");
    expect(labels(paletteActions(view({ viewMode: "list" })))).not.toContain("Switch to List");
  });

  it("lists every action and theme in order", () => {
    expect(labels(paletteActions(view()))).toEqual([
      "New Folder",
      "Import Files…",
      "Import Folders…",
      "New Shared Folder…",
      "Join a Shared Folder…",
      "Back Up Vault…",
      "Check Vault…",
      "Passwords",
      "Devices",
      "Settings",
      "Switch to List",
      "Lock Vault",
      "Theme: Graphite",
      "Theme: Ink",
      "Theme: Slate",
      "Theme: Midnight",
      "Theme: Rose",
      "Theme: Sage",
      "Theme: Forest",
      "Theme: Bordeaux",
      "Theme: Terminal",
      "Theme: Paper",
      "Theme: Sepia",
      "Theme: Porcelain",
      "Theme: Contrast",
      "Theme: New Year",
      "Theme: Valentine",
      "Theme: Blossom",
      "Theme: Easter",
      "Theme: Summer",
      "Theme: Birthday",
      "Theme: Autumn",
      "Theme: Halloween",
      "Theme: Christmas",
    ]);
  });
});

describe("paletteResults", () => {
  it("lists every action and no item for an empty query", () => {
    const results: PaletteResults = paletteResults("", view());
    expect(results.actions).toEqual(paletteActions(view()));
    expect(results.nodes).toEqual([]);
  });

  it("shows the folders above each item", () => {
    const results: PaletteResults = paletteResults("geyser", view());
    expect(results.nodes).toEqual([{ node: geyser, path: "Travel › Iceland 2026" }]);
  });

  it("names the vault for an item at the root", () => {
    expect(paletteResults("travel", view()).nodes[0]?.path).toBe("Fortress");
  });

  it("filters the actions with the same query", () => {
    expect(labels(paletteResults("midn", view()).actions)).toEqual(["Theme: Midnight"]);
  });

  it("returns nothing when nothing matches", () => {
    expect(paletteResults("qqq", view())).toEqual({ actions: [], nodes: [] });
  });

  it("caps the folders and files listed", () => {
    const many: FileNode[] = Array.from({ length: MATCH_LIMIT + 20 }, (_: unknown, index: number) =>
      file(`f${String(index)}`, null, `scan ${String(index)}.jpg`),
    );
    expect(paletteResults("scan", view({ nodes: many })).nodes).toHaveLength(MATCH_LIMIT);
  });
});
