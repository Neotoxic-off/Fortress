import { describe, expect, it } from "vitest";

import {
  dateFormats,
  formatModified,
  kindLabel,
  nameStemLength,
  parseViewMode,
  tileMeta,
  type ViewMode,
} from "./grid.js";
import type { VaultNode } from "./model.js";

function fileNamed(name: string, mime: string): VaultNode {
  return { kind: "file", id: name, parent: null, name, modified: 0, size: 1, mime };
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
    ["an archive", fileNamed("backup.zip", "application/zip"), "ZIP file"],
    ["an image without extension", fileNamed("scan", "image/png"), "Image"],
    ["a file without extension", fileNamed("LICENSE", "application/octet-stream"), "File"],
  ])("names the kind of %s", (_case: string, node: VaultNode, expected: string) => {
    expect(kindLabel(node)).toBe(expected);
  });
});

describe("formatModified", () => {
  const now = new Date(2026, 11, 20, 18, 30);
  const formats = dateFormats("en-GB");

  it.each<[string, Date, string]>([
    ["earlier today", new Date(2026, 11, 20, 14, 3), "Today, 14:03"],
    ["today at midnight", new Date(2026, 11, 20, 0, 0), "Today, 00:00"],
    ["yesterday", new Date(2026, 11, 19, 23, 59), "19 Dec 2026, 23:59"],
    ["last year", new Date(2025, 0, 2, 9, 5), "2 Jan 2025, 09:05"],
  ])("dates an item modified %s", (_case: string, modified: Date, expected: string) => {
    expect(formatModified(seconds(modified), now, formats)).toBe(expected);
  });
});

describe("parseViewMode", () => {
  it.each<[string | null, ViewMode]>([
    ["list", "list"],
    ["grid", "grid"],
    [null, "grid"],
    ["", "grid"],
    ["LIST", "grid"],
    ["columns", "grid"],
  ])("reads %j as %s", (stored: string | null, expected: ViewMode) => {
    expect(parseViewMode(stored)).toBe(expected);
  });
});
