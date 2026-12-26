import { describe, expect, it } from "vitest";

import type { FileNode, FolderNode, VaultNode } from "./model.js";
import {
  isPhoto,
  monthLabel,
  parseTaken,
  photoCount,
  photoSections,
  photoTime,
  photoTimeline,
  type PhotoGrouping,
  type PhotoSection,
} from "./photos.js";

/** Local midnight of 1 June 2026, in seconds, the way the vault stores `modified`. */
const JUNE: number = new Date(2026, 5, 1).getTime() / 1000;

function photo(name: string, taken: string | null, mime: string = "image/jpeg"): FileNode {
  return { kind: "file", id: name, parent: null, name, modified: JUNE, size: 1, mime, taken };
}

function names(files: readonly FileNode[]): string[] {
  return files.map((file: FileNode) => file.name);
}

const folder: FolderNode = {
  kind: "folder",
  id: "trips",
  parent: null,
  name: "Trips",
  modified: 0,
};
const lastOfYear: FileNode = photo("party.jpg", "2026-12-31T23:59:00");
const firstOfYear: FileNode = photo("fireworks.jpg", "2027-01-01T00:00:00");
const clip: FileNode = photo("clip.mp4", "2026-12-31T20:00:00", "video/mp4");
const undated: FileNode = photo("scan.png", null, "image/png");

describe("isPhoto", () => {
  it.each<[string, VaultNode, boolean]>([
    ["a JPEG", photo("a.jpg", null), true],
    ["a video", photo("a.mp4", null, "video/mp4"), true],
    ["an SVG drawing", photo("a.svg", null, "image/svg+xml"), false],
    ["a text file", photo("a.txt", null, "text/plain"), false],
    ["a folder", folder, false],
  ])("is %s a photo", (_case: string, node: VaultNode, expected: boolean) => {
    expect(isPhoto(node)).toBe(expected);
  });
});

describe("parseTaken", () => {
  it("reads the camera's time as local time", () => {
    expect(parseTaken("2021-07-04T09:30:15")).toBe(new Date(2021, 6, 4, 9, 30, 15).getTime());
  });

  it.each([
    ["a day the month does not have", "2026-02-30T10:00:00"],
    ["a thirteenth month", "2026-13-01T00:00:00"],
    ["an hour past 24", "2026-01-01T25:00:00"],
    ["the EXIF spelling", "2021:07:04 09:30:15"],
    ["a time zone", "2021-07-04T09:30:15Z"],
    ["no time", "2021-07-04"],
    ["empty text", ""],
  ])("rejects %s", (_case: string, taken: string) => {
    expect(parseTaken(taken)).toBeNull();
  });
});

describe("photoTime", () => {
  it.each<[string, FileNode, number]>([
    ["the date taken", lastOfYear, new Date(2026, 11, 31, 23, 59).getTime()],
    ["the modification date without a date taken", undated, JUNE * 1000],
    ["the modification date when the date taken is not one", photo("x.jpg", "soon"), JUNE * 1000],
  ])("is %s", (_case: string, file: FileNode, expected: number) => {
    expect(photoTime(file)).toBe(expected);
  });
});

describe("photoTimeline", () => {
  const trashed: FileNode = { ...photo("gone.jpg", "2030-01-01T00:00:00"), trashedAt: 1 };
  const note: FileNode = photo("notes.txt", null, "text/plain");
  const vault: readonly VaultNode[] = [
    undated,
    lastOfYear,
    folder,
    note,
    trashed,
    firstOfYear,
    clip,
  ];

  it("lists photos and videos outside the Trash, newest first", () => {
    expect(names(photoTimeline(vault, ""))).toEqual([
      "fireworks.jpg",
      "party.jpg",
      "clip.mp4",
      "scan.png",
    ]);
  });

  it("orders photos of the same moment by name", () => {
    const tied: FileNode[] = [
      photo("IMG 10.jpg", null),
      photo("IMG 2.jpg", null),
      photo("a.jpg", null),
    ];
    expect(names(photoTimeline(tied, ""))).toEqual(["a.jpg", "IMG 2.jpg", "IMG 10.jpg"]);
  });

  it("keeps the names that hold the query, case ignored", () => {
    expect(names(photoTimeline(vault, " PAR "))).toEqual(["party.jpg"]);
  });
});

describe("photoSections", () => {
  const timeline: FileNode[] = [firstOfYear, lastOfYear, clip, undated];

  type Cut = readonly (readonly [string, number])[];

  it.each<[PhotoGrouping, Cut]>([
    [
      "months",
      [
        ["January 2027", 1],
        ["December 2026", 2],
        ["June 2026", 1],
      ],
    ],
    [
      "years",
      [
        ["2027", 1],
        ["2026", 3],
      ],
    ],
    ["all", []],
  ])("cuts the timeline by %s at local midnight", (grouping: PhotoGrouping, expected: Cut) => {
    const sections: PhotoSection[] = photoSections(timeline, grouping);
    const cut: (string | number)[][] = sections.map((section: PhotoSection) => [
      section.label,
      section.files.length,
    ]);
    expect(cut).toEqual(expected);
  });

  it("has no section without photos", () => {
    expect(photoSections([], "months")).toEqual([]);
  });
});

describe("monthLabel", () => {
  it("names a month for a date no clock shows", () => {
    const absurd: FileNode = { ...undated, modified: Number.MAX_SAFE_INTEGER };
    expect(monthLabel(photoTime(absurd))).not.toBe("");
  });

  it("names the month and the year in English", () => {
    expect(monthLabel(new Date(2026, 11, 1).getTime())).toBe("December 2026");
  });
});

describe("photoCount", () => {
  it.each<[string, readonly FileNode[], string]>([
    ["photos", [lastOfYear, firstOfYear], "2 photos"],
    ["a video", [clip], "1 video"],
    ["photos and videos", [lastOfYear, clip], "1 photo · 1 video"],
    ["nothing", [], "Empty"],
  ])("counts %s", (_case: string, files: readonly FileNode[], expected: string) => {
    expect(photoCount(files)).toBe(expected);
  });
});
