import { describe, expect, it } from "vitest";

import type { ImportProgress, SharedFolder } from "./schema.js";
import { describeCopy, type FolderNews, folderNews } from "./sharedfolders.js";

function open(id: string, arrivals: number, name: string = id): SharedFolder {
  return { id, name, state: "open", role: "editor", arrivals, filesLeft: 0 };
}

describe("folderNews", () => {
  it("finds nothing in the same list", () => {
    const news: FolderNews = folderNews([open("a", 2)], [open("a", 2)], new Map([["a", 2]]));
    expect([news.changed, news.arrived]).toEqual([false, []]);
  });

  it("tells what arrived without calling the rows changed", () => {
    const news: FolderNews = folderNews(
      [open("a", 2), open("b", 0)],
      [open("a", 3), open("b", 0)],
      new Map([["a", 2]]),
    );
    expect([news.changed, news.arrived]).toEqual([false, ["a"]]);
  });

  it.each<[string, readonly SharedFolder[]]>([
    ["came", [open("a", 0), open("b", 0)]],
    ["went", []],
    ["has a new name", [open("a", 0, "New")]],
    ["closed", [{ id: "a", name: "a", state: "missing" }]],
  ])("sees a folder that %s", (_case: string, folders: readonly SharedFolder[]) => {
    expect(folderNews([open("a", 0)], folders, new Map()).changed).toBe(true);
  });
});

describe("describeCopy", () => {
  const progress: ImportProgress = {
    running: true,
    totalFiles: 3,
    doneFiles: 1,
    totalBytes: 300,
    doneBytes: 100,
    current: null,
    failures: [],
    cancelled: false,
    duplicates: 0,
    skipped: 0,
    repaired: 0,
  };
  it.each<[boolean, string]>([
    [true, "Copying 1 of 3 files…"],
    [false, "Copy finished"],
  ])("names a copy running: %s", (running: boolean, title: string) => {
    expect(describeCopy({ ...progress, running }).title).toBe(title);
  });
});
