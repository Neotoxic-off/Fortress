import { describe, expect, it } from "vitest";

import {
  ancestry,
  checkPassword,
  hintWithStrength,
  strengthLevel,
  childCounts,
  childrenOf,
  clickSelection,
  compareNodes,
  describeExport,
  describeImport,
  describeItems,
  EMPTY_SELECTION,
  extensionLabel,
  fileKind,
  folderRows,
  formatBytes,
  formatCount,
  groupByParent,
  type ImportSummary,
  indexById,
  isFile,
  isFolder,
  isPreviewable,
  isTrashed,
  joinPath,
  liveNodes,
  outermost,
  paletteIndex,
  retainSelection,
  searchNodes,
  selectAll,
  selectOnly,
  shortcutName,
  startScreen,
  stripWindow,
  totalSize,
  trashItems,
  withDescendants,
  unlockControls,
  visibleText,
  nameParts,
} from "./model.js";
import type {
  ClickModifiers,
  FileKind,
  FileNode,
  FolderNode,
  KeyPress,
  NamePart,
  NodeId,
  PasswordCheck,
  Selection,
  StartScreen,
  TreeRow,
  VaultNode,
} from "./model.js";
import { PATTERN_HINT } from "./password.js";
import type { ImportProgress } from "./schema.js";

type FileFields = Partial<Pick<FileNode, "mime" | "size" | "modified">>;

function folder(id: NodeId, parent: NodeId | null, name: string): FolderNode {
  return { kind: "folder", id, parent, name, modified: 0 };
}

function file(id: NodeId, parent: NodeId | null, name: string, fields: FileFields = {}): FileNode {
  return {
    kind: "file",
    id,
    parent,
    name,
    mime: "text/plain",
    taken: null,
    size: 0,
    modified: 0,
    ...fields,
  };
}

function idsOf(nodes: readonly VaultNode[]): NodeId[] {
  return nodes.map((node: VaultNode): NodeId => node.id);
}

function selection(ids: readonly NodeId[], anchor: NodeId | null): Selection {
  return { ids: new Set(ids), anchor };
}

function progress(fields: Partial<ImportProgress>): ImportProgress {
  return {
    running: false,
    totalFiles: 0,
    doneFiles: 0,
    totalBytes: 0,
    doneBytes: 0,
    current: null,
    failures: [],
    cancelled: false,
    duplicates: 0,
    skipped: 0,
    repaired: 0,
    ...fields,
  };
}

function press(key: string, modifiers: Partial<Omit<KeyPress, "key">> = {}): KeyPress {
  return { key, ctrlKey: false, metaKey: false, shiftKey: false, altKey: false, ...modifiers };
}

describe("fileKind", () => {
  it.each<[string, FileKind]>([
    ["image/png", "image"],
    ["video/mp4", "video"],
    ["audio/mpeg", "audio"],
    ["text/plain", "text"],
    ["text/markdown", "text"],
    ["application/json", "text"],
    ["application/pdf", "pdf"],
    ["image/svg+xml", "other"],
    ["application/zip", "other"],
    ["", "other"],
  ])("classifies %j as %s", (mime: string, expected: FileKind): void => {
    const kind: string = fileKind(mime);

    expect(kind).toBe(expected);
  });
});

describe("isPreviewable", () => {
  it.each<[FileKind, boolean]>([
    ["image", true],
    ["video", true],
    ["audio", true],
    ["pdf", true],
    ["text", true],
    ["other", false],
  ])("says whether %s opens in the viewer: %s", (kind: FileKind, expected: boolean): void => {
    expect(isPreviewable(kind)).toBe(expected);
  });
});

describe("isFolder and isFile", () => {
  it("tells folders from files", () => {
    const docs: FolderNode = folder("d", null, "Docs");
    const note: FileNode = file("n", null, "note.txt");

    expect([isFolder(docs), isFile(docs), isFolder(note), isFile(note)]).toEqual([
      true,
      false,
      false,
      true,
    ]);
  });
});

describe("compareNodes", () => {
  it("puts a folder before a file whatever their names", () => {
    const nodes: (FileNode | FolderNode)[] = [file("a", null, "a.txt"), folder("z", null, "zzz")];

    const sorted: (FileNode | FolderNode)[] = [...nodes].sort(compareNodes);

    expect(idsOf(sorted)).toEqual(["z", "a"]);
  });

  it("sorts numbers inside names in natural order", () => {
    const nodes: FileNode[] = [
      file("10", null, "file10"),
      file("2", null, "file2"),
      file("1", null, "file1"),
    ];

    const sorted: FileNode[] = [...nodes].sort(compareNodes);

    expect(idsOf(sorted)).toEqual(["1", "2", "10"]);
  });

  it("ignores letter case", () => {
    const upper: FileNode = file("upper", null, "Apple");
    const lower: FileNode = file("lower", null, "apple");

    const order: number = compareNodes(upper, lower);

    expect(order).toBe(0);
  });

  it("sorts names alphabetically regardless of case", () => {
    const nodes: FileNode[] = [file("b", null, "banana"), file("a", null, "Apple")];

    const sorted: FileNode[] = [...nodes].sort(compareNodes);

    expect(idsOf(sorted)).toEqual(["a", "b"]);
  });
});

describe("indexById and groupByParent", () => {
  const docs: FolderNode = folder("docs", null, "Docs");
  const note: FileNode = file("note", "docs", "note.txt");
  const top: FileNode = file("top", null, "top.txt");

  it("indexes nodes by id", () => {
    const byId: Map<NodeId, VaultNode> = indexById([docs, note]);

    expect(byId).toEqual(
      new Map<NodeId, VaultNode>([
        ["docs", docs],
        ["note", note],
      ]),
    );
  });

  it("groups nodes under their parent id, the root under null", () => {
    const groups: Map<NodeId | null, (FileNode | FolderNode)[]> = groupByParent([docs, note, top]);

    expect(groups).toEqual(
      new Map<NodeId | null, VaultNode[]>([
        [null, [docs, top]],
        ["docs", [note]],
      ]),
    );
  });
});

describe("childrenOf", () => {
  const docs: FolderNode = folder("docs", null, "Docs");
  const top: FileNode = file("top", null, "a.txt");
  const inner: FolderNode = folder("inner", "docs", "Inner");
  const nodes: (FileNode | FolderNode)[] = [top, inner, docs];

  it("lists the root children sorted, folders first", () => {
    const children: VaultNode[] = childrenOf(nodes, null);

    expect(idsOf(children)).toEqual(["docs", "top"]);
  });

  it("lists the children of a folder", () => {
    const children: VaultNode[] = childrenOf(nodes, "docs");

    expect(idsOf(children)).toEqual(["inner"]);
  });

  it("returns nothing for an unknown parent", () => {
    const children: VaultNode[] = childrenOf(nodes, "missing");

    expect(children).toEqual([]);
  });
});

describe("childCounts", () => {
  it("counts the direct children of each folder, not the root", () => {
    const nodes: (FileNode | FolderNode)[] = [
      folder("docs", null, "Docs"),
      file("a", "docs", "a.txt"),
      folder("inner", "docs", "Inner"),
      file("b", "inner", "b.txt"),
      file("top", null, "top.txt"),
    ];

    const counts: Map<NodeId, number> = childCounts(nodes);

    expect(counts).toEqual(
      new Map<NodeId, number>([
        ["docs", 2],
        ["inner", 1],
      ]),
    );
  });

  it("returns an empty map for no nodes", () => {
    const counts: Map<NodeId, number> = childCounts([]);

    expect(counts).toEqual(new Map<NodeId, number>());
  });
});

describe("searchNodes", () => {
  const nodes: (FileNode | FolderNode)[] = [
    file("report", null, "report.pdf"),
    folder("q1", "x", "Q1 Report"),
    file("photo", null, "photo.png"),
  ];

  it.each<[string]>([[""], ["   "]])("returns nothing for the blank query %j", (query: string) => {
    const found: VaultNode[] = searchNodes(nodes, query);

    expect(found).toEqual([]);
  });

  it("matches names case-insensitively, folders first", () => {
    const found: VaultNode[] = searchNodes(nodes, "REPORT");

    expect(idsOf(found)).toEqual(["q1", "report"]);
  });

  it("trims the query", () => {
    const found: VaultNode[] = searchNodes(nodes, "  photo  ");

    expect(idsOf(found)).toEqual(["photo"]);
  });
});

describe("ancestry", () => {
  const top: FolderNode = folder("top", null, "Top");
  const middle: FolderNode = folder("middle", "top", "Middle");
  const bottom: FolderNode = folder("bottom", "middle", "Bottom");
  const byId: Map<NodeId, VaultNode> = indexById([top, middle, bottom]);

  it("is empty for the root", () => {
    const chain: FolderNode[] = ancestry(byId, null);

    expect(chain).toEqual([]);
  });

  it("lists the folders from the root down to the given one", () => {
    const chain: FolderNode[] = ancestry(byId, "bottom");

    expect(chain).toEqual([top, middle, bottom]);
  });

  it("is empty for a missing id", () => {
    const chain: FolderNode[] = ancestry(byId, "missing");

    expect(chain).toEqual([]);
  });

  it("lists each folder once when the parents form a cycle", () => {
    const left: FolderNode = folder("left", "right", "Left");
    const right: FolderNode = folder("right", "left", "Right");

    const chain: FolderNode[] = ancestry(indexById([left, right]), "left");

    expect(chain).toEqual([right, left]);
  });
});

describe("withDescendants", () => {
  const nodes: (FileNode | FolderNode)[] = [
    folder("top", null, "Top"),
    folder("inner", "top", "Inner"),
    file("deep", "inner", "deep.txt"),
    file("other", null, "other.txt"),
  ];

  it("adds everything nested inside the given ids", () => {
    const ids: Set<NodeId> = withDescendants(nodes, ["top"]);

    expect(ids).toEqual(new Set(["top", "inner", "deep"]));
  });

  it("keeps an unknown id", () => {
    const ids: Set<NodeId> = withDescendants(nodes, ["ghost"]);

    expect(ids).toEqual(new Set(["ghost"]));
  });
});

describe("folderRows", () => {
  const alpha: FolderNode = folder("alpha", null, "alpha");
  const beta: FolderNode = folder("beta", null, "Beta");
  const child: FolderNode = folder("child", "alpha", "Child");
  const grand: FolderNode = folder("grand", "child", "Grand");
  const nodes: (FileNode | FolderNode)[] = [
    beta,
    grand,
    child,
    alpha,
    file("note", "beta", "note.txt"),
  ];

  it("shows only the roots when nothing is expanded, sorted by name", () => {
    const rows: TreeRow[] = folderRows(nodes, new Set());

    expect(rows).toEqual<TreeRow[]>([
      { folder: alpha, depth: 0, hasChildren: true, expanded: false },
      { folder: beta, depth: 0, hasChildren: false, expanded: false },
    ]);
  });

  it("shows the children of an expanded folder one level deeper", () => {
    const rows: TreeRow[] = folderRows(nodes, new Set(["alpha", "beta"]));

    expect(rows).toEqual<TreeRow[]>([
      { folder: alpha, depth: 0, hasChildren: true, expanded: true },
      { folder: child, depth: 1, hasChildren: true, expanded: false },
      { folder: beta, depth: 0, hasChildren: false, expanded: false },
    ]);
  });

  it('expands every folder with "all"', () => {
    const rows: TreeRow[] = folderRows(nodes, "all");

    expect(rows).toEqual<TreeRow[]>([
      { folder: alpha, depth: 0, hasChildren: true, expanded: true },
      { folder: child, depth: 1, hasChildren: true, expanded: true },
      { folder: grand, depth: 2, hasChildren: false, expanded: false },
      { folder: beta, depth: 0, hasChildren: false, expanded: false },
    ]);
  });

  it("leaves out a hidden folder and its subtree", () => {
    const rows: TreeRow[] = folderRows(nodes, "all", new Set(["child"]));

    expect(rows).toEqual<TreeRow[]>([
      { folder: alpha, depth: 0, hasChildren: false, expanded: false },
      { folder: beta, depth: 0, hasChildren: false, expanded: false },
    ]);
  });
});

describe("clickSelection", () => {
  const order: string[] = ["a", "b", "c", "d", "e"];
  const plain: ClickModifiers = { toggle: false, range: false };
  const toggle: ClickModifiers = { toggle: true, range: false };
  const range: ClickModifiers = { toggle: false, range: true };
  const both: ClickModifiers = { toggle: true, range: true };

  it.each<{
    name: string;
    before: Selection;
    id: NodeId;
    modifiers: ClickModifiers;
    after: Selection;
  }>([
    {
      name: "a plain click selects only the item",
      before: selection(["a", "b"], "a"),
      id: "c",
      modifiers: plain,
      after: selection(["c"], "c"),
    },
    {
      name: "a toggle click adds the item and moves the anchor",
      before: selection(["a"], "a"),
      id: "c",
      modifiers: toggle,
      after: selection(["a", "c"], "c"),
    },
    {
      name: "a toggle click removes a selected item",
      before: selection(["a", "c"], "a"),
      id: "c",
      modifiers: toggle,
      after: selection(["a"], "c"),
    },
    {
      name: "a range click selects forward from the anchor and drops the rest",
      before: selection(["b", "e"], "b"),
      id: "d",
      modifiers: range,
      after: selection(["b", "c", "d"], "b"),
    },
    {
      name: "a range click selects backward from the anchor",
      before: selection(["d"], "d"),
      id: "b",
      modifiers: range,
      after: selection(["b", "c", "d"], "d"),
    },
    {
      name: "a range and toggle click keeps the current selection",
      before: selection(["a", "c"], "c"),
      id: "e",
      modifiers: both,
      after: selection(["a", "c", "d", "e"], "c"),
    },
    {
      name: "a range click without anchor selects only the item",
      before: EMPTY_SELECTION,
      id: "c",
      modifiers: range,
      after: selection(["c"], "c"),
    },
    {
      name: "a range and toggle click without anchor toggles the item",
      before: selection(["a"], null),
      id: "c",
      modifiers: both,
      after: selection(["a", "c"], "c"),
    },
    {
      name: "a range click from an anchor not in the order selects only the item",
      before: selection(["z"], "z"),
      id: "c",
      modifiers: range,
      after: selection(["c"], "z"),
    },
    {
      name: "a range and toggle click from an anchor not in the order adds the item",
      before: selection(["z"], "z"),
      id: "c",
      modifiers: both,
      after: selection(["z", "c"], "z"),
    },
  ])(
    "$name",
    ({
      before,
      id,
      modifiers,
      after,
    }: {
      before: Selection;
      id: NodeId;
      modifiers: ClickModifiers;
      after: Selection;
    }): void => {
      const result: Selection = clickSelection(before, order, id, modifiers);

      expect(result).toEqual(after);
    },
  );
});

describe("selectOnly, selectAll and retainSelection", () => {
  it("selects one item and anchors on it", () => {
    const result: Selection = selectOnly("a");

    expect(result).toEqual(selection(["a"], "a"));
  });

  it("selects every item and anchors on the first", () => {
    const result: Selection = selectAll(["a", "b"]);

    expect(result).toEqual(selection(["a", "b"], "a"));
  });

  it("selects nothing in an empty order", () => {
    const result: Selection = selectAll([]);

    expect(result).toEqual(EMPTY_SELECTION);
  });

  it("drops ids that are no longer listed and keeps a listed anchor", () => {
    const result: Selection = retainSelection(selection(["a", "b", "c"], "a"), ["a", "c"]);

    expect(result).toEqual(selection(["a", "c"], "a"));
  });

  it("clears an anchor that is no longer listed", () => {
    const result: Selection = retainSelection(selection(["a", "b"], "b"), ["a"]);

    expect(result).toEqual(selection(["a"], null));
  });
});

describe("formatBytes", () => {
  it.each<[number, string]>([
    [0, "0 bytes"],
    [1, "1 byte"],
    [999, "999 bytes"],
    [1000, "1.0 KB"],
    [1500, "1.5 KB"],
    [99_949, "99.9 KB"],
    [99_950, "100 KB"],
    [999_500, "1.0 MB"],
    [999_999, "1.0 MB"],
    [99_950_000, "100 MB"],
    [12_400_000_000, "12.4 GB"],
    [1_000_000_000_000, "1.0 TB"],
    [5_000_000_000_000_000_000, "5000000 TB"],
  ])("formats %i bytes as %s", (bytes: number, expected: string): void => {
    const text: string = formatBytes(bytes);

    expect(text).toBe(expected);
  });
});

describe("formatCount", () => {
  it.each<[number, string]>([
    [0, "0 items"],
    [1, "1 item"],
    [1284, "1,284 items"],
  ])("formats %i as %s", (count: number, expected: string): void => {
    const text: string = formatCount(count, "item");

    expect(text).toBe(expected);
  });
});

describe("totalSize", () => {
  it("sums the file sizes and ignores folders", () => {
    const nodes: (FileNode | FolderNode)[] = [
      folder("dir", null, "Folder"),
      file("a", null, "a.txt", { size: 1000 }),
      file("b", null, "b.txt", { size: 500 }),
    ];

    const size: number = totalSize(nodes);

    expect(size).toBe(1500);
  });

  it("is zero for no nodes", () => {
    const size: number = totalSize([]);

    expect(size).toBe(0);
  });
});

describe("describeItems", () => {
  it.each<[string, VaultNode[], string]>([
    ["no items as Empty", [], "Empty"],
    ["items without bytes as a count", [folder("a", null, "A"), folder("b", null, "B")], "2 items"],
    ["one empty file as 1 item", [file("a", null, "a.txt")], "1 item"],
    [
      "items with bytes as a count and a size",
      [folder("a", null, "A"), file("b", null, "b.txt", { size: 1500 })],
      "2 items · 1.5 KB",
    ],
  ])("describes %s", (_: string, nodes: VaultNode[], expected: string): void => {
    const text: string = describeItems(nodes);

    expect(text).toBe(expected);
  });
});

describe("extensionLabel", () => {
  it.each<[string, string]>([
    ["report.pdf", "PDF"],
    ["archive.tar.gz", "GZ"],
    ["README", ""],
    [".env", ""],
    ["notes.", ""],
    ["", ""],
  ])("labels %j as %j", (name: string, expected: string): void => {
    const label: string = extensionLabel(name);

    expect(label).toBe(expected);
  });
});

describe("paletteIndex", () => {
  it("is the character code sum modulo the palette size", () => {
    const index: number = paletteIndex("abc", 5);

    expect(index).toBe(4);
  });

  it("is stable for the same id", () => {
    const first: number = paletteIndex("some-id", 7);

    const second: number = paletteIndex("some-id", 7);

    expect(second).toBe(first);
  });

  it("is zero for an empty palette", () => {
    const index: number = paletteIndex("abc", 0);

    expect(index).toBe(0);
  });
});

describe("joinPath", () => {
  it.each<[string, string, string]>([
    ["C:\\Users\\neo", "Vault", "C:\\Users\\neo\\Vault"],
    ["C:\\", "Vault", "C:\\Vault"],
    ["/home/neo", "Vault", "/home/neo/Vault"],
    ["/home/neo/", "Vault", "/home/neo/Vault"],
    ["/", "Vault", "/Vault"],
  ])("joins %j and %j as %j", (parent: string, child: string, expected: string): void => {
    const path: string = joinPath(parent, child);

    expect(path).toBe(expected);
  });
});

describe("checkPassword", () => {
  const minimum: number = 10;
  const enough: string = "tulip-moon";

  it.each<{ name: string; password: string; confirmation: string; expected: PasswordCheck }>([
    {
      name: "asks for the minimum length when empty",
      password: "",
      confirmation: "",
      expected: { ready: false, hint: "Use at least 10 characters.", strength: 0 },
    },
    {
      name: "counts the missing characters when short",
      password: "abcd",
      confirmation: "abcd",
      expected: { ready: false, hint: "6 more characters needed.", strength: 0.25 },
    },
    {
      name: "says one more character when one short",
      password: "tulip-moo",
      confirmation: "",
      expected: { ready: false, hint: "1 more character needed.", strength: 0.5625 },
    },
    {
      name: "asks to confirm when the confirmation is empty",
      password: enough,
      confirmation: "",
      expected: { ready: false, hint: "Type the password again to confirm it.", strength: 0.625 },
    },
    {
      name: "reports a mismatch",
      password: enough,
      confirmation: `${enough}b`,
      expected: { ready: false, hint: "The passwords don’t match.", strength: 0.625 },
    },
    {
      name: "is ready at exactly the minimum length when confirmed",
      password: enough,
      confirmation: enough,
      expected: { ready: true, hint: "Ready. Keep this password somewhere safe.", strength: 0.625 },
    },
    {
      name: "counts an emoji as one character",
      password: "🔒tulip-mo🔑",
      confirmation: "🔒tulip-mo🔑",
      expected: { ready: true, hint: "Ready. Keep this password somewhere safe.", strength: 0.625 },
    },
    {
      name: "refuses one repeated character",
      password: "a".repeat(minimum),
      confirmation: "a".repeat(minimum),
      expected: { ready: false, hint: PATTERN_HINT, strength: 0 },
    },
    {
      name: "refuses a straight run",
      password: "0123456789",
      confirmation: "0123456789",
      expected: { ready: false, hint: PATTERN_HINT, strength: 0 },
    },
    {
      name: "caps the strength at 1",
      password: "correct horse battery staple",
      confirmation: "correct horse battery staple",
      expected: { ready: true, hint: "Ready. Keep this password somewhere safe.", strength: 1 },
    },
  ])(
    "$name",
    ({
      password,
      confirmation,
      expected,
    }: {
      password: string;
      confirmation: string;
      expected: PasswordCheck;
    }): void => {
      const check: PasswordCheck = checkPassword(password, confirmation, minimum);

      expect(check).toEqual(expected);
    },
  );
});

describe("strengthLevel", () => {
  it.each<[number, string]>([
    [0, ""],
    [0.1, "weak"],
    [0.5625, "weak"],
    [0.625, "fair"],
    [0.99, "fair"],
    [1, "strong"],
  ])("names a strength of %s as %j", (strength: number, expected: string): void => {
    expect(strengthLevel(strength)).toBe(expected);
  });
});

describe("hintWithStrength", () => {
  it.each<[string, PasswordCheck, string]>([
    [
      "leaves the hint alone before anything counts",
      { ready: false, hint: "Use at least 10 characters.", strength: 0 },
      "Use at least 10 characters.",
    ],
    [
      "puts the level before the hint",
      { ready: true, hint: "Ready. Keep this password somewhere safe.", strength: 1 },
      "Strength: strong. Ready. Keep this password somewhere safe.",
    ],
  ])("%s", (_: string, check: PasswordCheck, expected: string): void => {
    expect(hintWithStrength(check)).toBe(expected);
  });
});

describe("describeImport", () => {
  it("measures progress in bytes while running", () => {
    const summary: ImportSummary = describeImport(
      progress({
        running: true,
        totalFiles: 2000,
        doneFiles: 1284,
        totalBytes: 2000,
        doneBytes: 500,
      }),
    );

    expect(summary).toEqual({
      title: "Encrypting into your vault",
      detail: "1,284 of 2,000 items · 500 bytes of 2.0 KB",
      ratio: 0.25,
    });
  });

  it("falls back to files when there are no bytes", () => {
    const summary: ImportSummary = describeImport(
      progress({ running: true, totalFiles: 4, doneFiles: 1 }),
    );

    expect(summary).toEqual({
      title: "Encrypting into your vault",
      detail: "1 of 4 items · 0 bytes of 0 bytes",
      ratio: 0.25,
    });
  });

  it("is at zero when there is nothing yet", () => {
    const summary: ImportSummary = describeImport(progress({}));

    expect(summary).toEqual({
      title: "Import finished",
      detail: "0 of 0 items · 0 bytes of 0 bytes",
      ratio: 0,
    });
  });

  it.each<[string, Partial<ImportProgress>, string]>([
    ["stopping", { running: true, cancelled: true }, "Cancelling the import…"],
    ["cancelled", { cancelled: true }, "Import cancelled"],
  ])("titles an import %s", (_case: string, fields: Partial<ImportProgress>, expected: string) => {
    expect(describeImport(progress(fields)).title).toBe(expected);
  });

  it("clamps the ratio at 1", () => {
    const summary: ImportSummary = describeImport(
      progress({ totalFiles: 1, doneFiles: 1, totalBytes: 1000, doneBytes: 3000 }),
    );

    expect(summary.ratio).toBe(1);
  });
});

describe("describeExport", () => {
  it.each<[string, Partial<ImportProgress>, string]>([
    ["running", { running: true, totalFiles: 40, doneFiles: 12 }, "Exporting 12 of 40…"],
    ["done", { totalFiles: 40, doneFiles: 40 }, "Export finished"],
    ["stopping", { running: true, cancelled: true }, "Cancelling the export…"],
    ["cancelled", { cancelled: true }, "Export cancelled"],
  ])("titles an export %s", (_case: string, fields: Partial<ImportProgress>, expected: string) => {
    expect(describeExport(progress(fields)).title).toBe(expected);
  });

  it("measures progress in bytes and says the copies are unencrypted", () => {
    const summary: ImportSummary = describeExport(
      progress({ running: true, totalFiles: 2, doneFiles: 1, totalBytes: 2000, doneBytes: 500 }),
    );

    expect(summary).toEqual({
      title: "Exporting 1 of 2…",
      detail: "500 bytes of 2.0 KB · unencrypted copies",
      ratio: 0.25,
    });
  });
});

describe("trash filtering", () => {
  const trips: FolderNode = folder("trips", null, "Trips");
  const old: FolderNode = { ...folder("old", null, "Old"), trashedAt: 5 };
  const inside: FileNode = file("inside", "old", "inside.txt");
  const loose: FileNode = { ...file("loose", null, "loose.txt"), trashedAt: 6 };
  const kept: FileNode = file("kept", "trips", "kept.txt");
  const nodes: readonly VaultNode[] = [trips, old, inside, loose, kept];

  it("keeps only what is outside the Trash", () => {
    expect(idsOf(liveNodes(nodes))).toEqual(["trips", "kept"]);
  });

  it("lists the trashed items themselves, folders first", () => {
    expect(idsOf(trashItems(nodes))).toEqual(["old", "loose"]);
  });

  it.each<[VaultNode, boolean]>([
    [old, true],
    [inside, false],
    [kept, false],
  ])("marks %o as trashed: %s", (node: VaultNode, expected: boolean) => {
    expect(isTrashed(node)).toBe(expected);
  });
});

describe("stripWindow", () => {
  it.each<[string, number, number, [number, number]]>([
    ["at the start", 10, 0, [0, 5]],
    ["in the middle", 10, 5, [3, 8]],
    ["at the end", 10, 9, [5, 10]],
    ["shorter than the window", 3, 1, [0, 3]],
    ["empty", 0, 0, [0, 0]],
  ])(
    "keeps the window inside the strip %s",
    (_: string, length: number, index: number, expected: [number, number]): void => {
      const window: [number, number] = stripWindow(length, index, 2);

      expect(window).toEqual(expected);
    },
  );
});

describe("shortcutName", () => {
  it.each<[string, KeyPress, string]>([
    ["names Ctrl as mod", press("N", { ctrlKey: true, shiftKey: true }), "mod+shift+n"],
    ["names Cmd as mod", press("a", { metaKey: true }), "mod+a"],
    ["names Ctrl and Cmd together once", press("s", { ctrlKey: true, metaKey: true }), "mod+s"],
    [
      "orders mod, alt then shift",
      press("K", { shiftKey: true, altKey: true, ctrlKey: true }),
      "mod+alt+shift+k",
    ],
    ["lowercases a plain key", press("Escape"), "escape"],
  ])("%s", (_: string, keyPress: KeyPress, expected: string): void => {
    const name: string = shortcutName(keyPress);

    expect(name).toBe(expected);
  });
});

describe("startScreen", () => {
  const locked: { vaultPath: string; initialized: boolean; unlocked: boolean; showing: boolean } = {
    vaultPath: "E:\\Fortress Vault",
    initialized: true,
    unlocked: false,
    showing: false,
  };

  it.each<[string, Parameters<typeof startScreen>[0], StartScreen]>([
    ["setup when no vault was ever opened", { ...locked, vaultPath: null }, "setup"],
    ["missing when the vault opened last is gone", { ...locked, initialized: false }, "missing"],
    ["lock when the vault is there", locked, "lock"],
    ["app when it is open", { ...locked, unlocked: true }, "app"],
    [
      "app when its drive went away while open",
      { ...locked, unlocked: true, initialized: false },
      "app",
    ],
    ["only during Show Only These", { ...locked, unlocked: true, showing: true }, "only"],
  ])("is %s", (_case: string, status: Parameters<typeof startScreen>[0], expected: StartScreen) => {
    expect(startScreen(status)).toBe(expected);
  });
});

describe("outermost", () => {
  const tree: readonly VaultNode[] = [
    { kind: "folder", id: "trips", parent: null, name: "Trips", modified: 0 },
    { kind: "folder", id: "rome", parent: "trips", name: "Rome", modified: 0 },
    {
      kind: "file",
      id: "note",
      parent: "rome",
      name: "n.txt",
      modified: 0,
      size: 1,
      mime: "",
      taken: null,
    },
    {
      kind: "file",
      id: "beach",
      parent: null,
      name: "b.jpg",
      modified: 0,
      size: 1,
      mime: "",
      taken: null,
    },
  ];

  it.each<[string, string[], string[]]>([
    ["keeps items side by side", ["trips", "beach"], ["trips", "beach"]],
    ["drops a child of a given folder", ["trips", "rome"], ["trips"]],
    ["drops a grandchild of a given folder", ["note", "trips"], ["trips"]],
    ["keeps a child whose folder is not given", ["note"], ["note"]],
    ["keeps an unknown id", ["gone"], ["gone"]],
    ["gives nothing for nothing", [], []],
  ])("%s", (_case: string, ids: string[], expected: string[]) => {
    expect(outermost(tree, ids)).toEqual(expected);
  });
});

describe("unlockControls", () => {
  it("locks the form and says the password is being checked while checking", () => {
    expect(unlockControls(true)).toEqual({ locked: true, status: "Unlocking…" });
  });

  it("frees the form and shows no status otherwise", () => {
    expect(unlockControls(false)).toEqual({ locked: false, status: "" });
  });
});

describe("visibleText", () => {
  it.each<[string, string]>([
    ["it's été 日本 (50%).txt", "it's été 日本 (50%).txt"],
    ["a\nb\u0085", "a[U+000A]b[U+0085]"],
    ["\u200F\u2066x\u2069", "[U+200F][U+2066]x[U+2069]"],
    ["invoice\u202Efdp.exe", "invoice[U+202E]fdp.exe"],
  ])("writes %j as %j", (text: string, expected: string) => {
    expect(visibleText(text)).toBe(expected);
  });
});

describe("nameParts", () => {
  it.each<[string, readonly NamePart[]]>([
    ["", [{ text: "", code: false }]],
    ["été.txt", [{ text: "été.txt", code: false }]],
    [
      "invoice\u202Efdp.exe",
      [
        { text: "invoice", code: false },
        { text: "U+202E", code: true },
        { text: "fdp.exe", code: false },
      ],
    ],
    [
      "\u2067\u061Cx\u200E",
      [
        { text: "U+2067", code: true },
        { text: "U+061C", code: true },
        { text: "x", code: false },
        { text: "U+200E", code: true },
      ],
    ],
    ["\u202A\u202B\u202C\u202D", ["202A", "202B", "202C", "202D"].map(codePart)],
    ["\u2066\u2068\u2069\u200F", ["2066", "2068", "2069", "200F"].map(codePart)],
  ])("cuts %j into %j", (text: string, expected: readonly NamePart[]) => {
    expect(nameParts(text)).toEqual(expected);
  });
});

function codePart(hex: string): NamePart {
  return { text: `U+${hex}`, code: true };
}
