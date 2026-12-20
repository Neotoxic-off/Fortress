import { describe, expect, it } from "vitest";

import type { FileNode } from "./model.js";
import {
  audioMeta,
  counterText,
  fullScreenMessage,
  isMarkdown,
  keepsOwnKey,
  nextSlide,
  truncationNote,
  wrapIndex,
} from "./viewer.js";

function audioFile(name: string, size: number): FileNode {
  return {
    id: "a1",
    parent: null,
    name,
    modified: 0,
    kind: "file",
    size,
    mime: "audio/mpeg",
    taken: null,
  };
}

function textFile(name: string, mime: string): FileNode {
  return { id: "t1", parent: null, name, modified: 0, kind: "file", size: 10, mime, taken: null };
}

describe("wrapIndex", () => {
  it.each([
    [0, 3, 0],
    [2, 3, 2],
    [3, 3, 0],
    [-1, 3, 2],
    [-4, 3, 2],
    [0, 1, 0],
  ])(
    "brings %i back into a list of %i as %i",
    (index: number, length: number, expected: number) => {
      expect(wrapIndex(index, length)).toBe(expected);
    },
  );
});

describe("counterText", () => {
  it.each([
    [2, 12, 500, "3 of 12"],
    [0, 2, 500, "1 of 2"],
    [999, 1500, 500, "1,000 of 1,500"],
    [0, 1, 4_200_000, "4.2 MB"],
    [0, 0, 1, "1 byte"],
  ])(
    "shows position %i of %i (size %i) as %j",
    (index: number, count: number, size: number, expected: string) => {
      expect(counterText(index, count, size)).toBe(expected);
    },
  );
});

describe("audioMeta", () => {
  it.each([
    ["road-trip.mp3", 4_200_000, "MP3 · 4.2 MB"],
    ["voice memo", 999, "999 bytes"],
    [".hidden", 1000, "1.0 KB"],
  ])("describes %j of %i bytes as %j", (name: string, size: number, expected: string) => {
    expect(audioMeta(audioFile(name, size))).toBe(expected);
  });
});

describe("truncationNote", () => {
  it.each([
    [0, null],
    [524_287, null],
    [524_288, null],
    [524_289, "Showing the first 512 KB."],
    [9_000_000, "Showing the first 512 KB."],
  ])("for a file of %i bytes is %j", (size: number, expected: string | null) => {
    expect(truncationNote(size)).toBe(expected);
  });
});

describe("isMarkdown", () => {
  it.each([
    ["README.md", "text/plain", true],
    ["notes.MARKDOWN", "text/plain", true],
    ["notes", "text/markdown", true],
    ["notes.txt", "text/plain", false],
    ["md", "text/plain", false],
    ["data.json", "application/json", false],
  ])("says %j (%s) is Markdown: %s", (name: string, mime: string, expected: boolean) => {
    expect(isMarkdown(textFile(name, mime))).toBe(expected);
  });
});

describe("nextSlide", () => {
  it.each<[number, number, number | null]>([
    [0, 3, 1],
    [1, 3, 2],
    [2, 3, null],
    [0, 1, null],
  ])("after photo %s of %s shows %s", (index: number, length: number, expected: number | null) => {
    expect(nextSlide(index, length)).toBe(expected);
  });
});

describe("fullScreenMessage", () => {
  it.each<[boolean, string]>([
    [true, "fullScreen:on"],
    [false, "fullScreen:off"],
  ])("asks for full screen %s with %s", (on: boolean, expected: string) => {
    expect(fullScreenMessage(on)).toBe(expected);
  });
});

describe("keepsOwnKey", () => {
  it.each<[string, string, string, boolean]>([
    ["a focused button keeps Space", " ", "BUTTON", true],
    ["a focused link keeps Space", " ", "A", true],
    ["a focused button lets Escape close", "escape", "BUTTON", false],
    ["a focused button lets arrows step", "arrowright", "BUTTON", false],
    ["the stage lets Space close", " ", "DIV", false],
    ["a player keeps Space", " ", "VIDEO", true],
    ["a player keeps arrows", "arrowleft", "AUDIO", true],
    ["a player lets Escape close", "escape", "VIDEO", false],
    ["nothing focused lets Space close", " ", "", false],
  ])("%s", (_case: string, key: string, tagName: string, expected: boolean) => {
    expect(keepsOwnKey(key, tagName)).toBe(expected);
  });
});
