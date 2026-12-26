import { describe, expect, it } from "vitest";

import {
  dateFormats,
  type DateFormats,
  formatModified,
  kindLabel,
  nameStemLength,
  tileMeta,
  tileSignature,
} from "./grid.js";
import type { FileNode, VaultNode } from "./model.js";

function fileNamed(name: string, mime: string): VaultNode {
  return { kind: "file", id: name, parent: null, name, modified: 0, size: 1, mime, taken: null };
}

function seconds(date: Date): number {
  return date.getTime() / 1000;
}

const folder: VaultNode = { kind: "folder", id: "f", parent: null, name: "Trips", modified: 0 };
const file: VaultNode = {
  kind: "file",
  id: "a",
  parent: null,
  name: "beach.jpg",
  modified: 0,
  size: 2_400_000,
  mime: "image/jpeg",
  taken: null,
};

describe("tileMeta", () => {
  it.each<[string, VaultNode, number, string]>([
    ["an empty folder", folder, 0, "Empty"],
    ["a folder with one item", folder, 1, "1 item"],
    ["a folder with many items", folder, 1284, "1,284 items"],
    ["a file", file, 0, "2.4 MB"],
  ])("describes %s", (_case: string, node: VaultNode, childCount: number, expected: string) => {
    expect(tileMeta(node, childCount)).toBe(expected);
  });
});

describe("tileSignature", () => {
  const now: Date = new Date(2026, 11, 20, 18, 30);
  const tomorrow: Date = new Date(2026, 11, 21, 18, 30);
  const today: FileNode = { ...file, modified: seconds(new Date(2026, 11, 20, 9, 0)) };

  it("stays the same for an unchanged item", () => {
    expect(tileSignature(today, "2.4 MB", now)).toBe(tileSignature({ ...today }, "2.4 MB", now));
  });

  it.each<[string, VaultNode, string, Date]>([
    ["renamed", { ...today, name: "dune.jpg" }, "2.4 MB", now],
    ["of another type", { ...today, mime: "image/png" }, "2.4 MB", now],
    ["resized", { ...today, size: 2_400_001 }, "2.4 MB", now],
    ["modified again", { ...today, modified: today.modified + 1 }, "2.4 MB", now],
    ["with another detail", today, "2.5 MB", now],
    ["no longer modified today", today, "2.4 MB", tomorrow],
    [
      "now a folder",
      { ...folder, id: today.id, name: today.name, modified: today.modified },
      "2.4 MB",
      now,
    ],
  ])("changes for an item %s", (_case: string, node: VaultNode, meta: string, at: Date) => {
    expect(tileSignature(node, meta, at)).not.toBe(tileSignature(today, "2.4 MB", now));
  });
});

describe("nameStemLength", () => {
  it.each([
    ["report.pdf", true, 6],
    ["archive.tar.gz", true, 11],
    ["README", true, 6],
    [".env", true, 4],
    ["trailing.", true, 9],
    ["v1.2 drafts", false, 11],
    ["", true, 0],
  ])(
    "preselects the stem of %s (file: %s) up to %s",
    (name: string, isFile: boolean, expected: number) => {
      expect(nameStemLength(name, isFile)).toBe(expected);
    },
  );
});

describe("kindLabel", () => {
  it.each<[string, VaultNode, string]>([
    ["a folder", folder, "Folder"],
    ["a JPEG photo", fileNamed("beach.jpeg", "image/jpeg"), "JPEG image"],
    ["an MP4 video", fileNamed("clip.mp4", "video/mp4"), "MP4 video"],
    ["an MP3 song", fileNamed("song.mp3", "audio/mpeg"), "MP3 audio"],
    ["a PDF", fileNamed("report.pdf", "application/pdf"), "PDF document"],
    ["a text file", fileNamed("notes.txt", "text/plain"), "TXT document"],
    ["an archive", fileNamed("backup.zip", "application/zip"), "ZIP archive"],
    ["an image without extension", fileNamed("scan", "image/png"), "Image"],
    ["a file without extension", fileNamed("LICENSE", "application/octet-stream"), "File"],
  ])("names the kind of %s", (_case: string, node: VaultNode, expected: string) => {
    expect(kindLabel(node)).toBe(expected);
  });
});

describe("formatModified", () => {
  const now: Date = new Date(2026, 11, 20, 18, 30);
  const formats: DateFormats = dateFormats("en-GB");

  it.each<[string, Date, string]>([
    ["earlier today", new Date(2026, 11, 20, 14, 3), "Today, 14:03"],
    ["today at midnight", new Date(2026, 11, 20, 0, 0), "Today, 00:00"],
    ["yesterday", new Date(2026, 11, 19, 23, 59), "19 Dec 2026, 23:59"],
    ["last year", new Date(2025, 0, 2, 9, 5), "2 Jan 2025, 09:05"],
  ])("dates an item modified %s", (_case: string, modified: Date, expected: string) => {
    expect(formatModified(seconds(modified), now, formats)).toBe(expected);
  });

  it("is empty for a date no clock shows", () => {
    expect(formatModified(Number.MAX_SAFE_INTEGER, now, formats)).toBe("");
  });
});
