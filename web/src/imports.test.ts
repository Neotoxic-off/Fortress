import { describe, expect, it } from "vitest";

import { baseName, exportedMessage } from "./imports.js";

describe("baseName", () => {
  it.each([
    ["C:\\Users\\neo\\Pictures\\beach.jpg", "beach.jpg"],
    ["/home/neo/music/song.mp3", "song.mp3"],
    ["C:\\Users\\neo\\Trip\\", "Trip"],
    ["D:/mixed\\separators/clip.mov", "clip.mov"],
    ["notes.txt", "notes.txt"],
    ["", ""],
  ])("returns the last part of %j", (path: string, expected: string) => {
    expect(baseName(path)).toBe(expected);
  });
});

describe("exportedMessage", () => {
  it.each([
    [1, "Exported 1 file."],
    [1284, "Exported 1,284 files."],
  ])("tells %s exported files as %s", (files: number, expected: string) => {
    expect(exportedMessage(files)).toBe(expected);
  });
});
