import { describe, expect, it } from "vitest";

import type { ImportProgress } from "./schema.js";
import { backedUpMessage, checkedMessage, describeBackup, describeCheck } from "./vaultcare.js";

const RUNNING: ImportProgress = {
  running: true,
  totalFiles: 40,
  doneFiles: 10,
  totalBytes: 4000,
  doneBytes: 1000,
  current: "beach.jpg",
  failures: [],
  cancelled: false,
  duplicates: 0,
  skipped: 0,
};

describe("describeCheck", () => {
  it("counts the files checked while running", () => {
    expect(describeCheck(RUNNING)).toEqual({
      title: "Checking 10 of 40 files…",
      detail: "Each file is decrypted to find damage. Nothing is changed.",
      ratio: 0.25,
    });
  });

  it("says the check finished once it stopped", () => {
    expect(describeCheck({ ...RUNNING, running: false }).title).toBe("Check finished");
  });
});

describe("describeBackup", () => {
  it("counts the files backed up while running", () => {
    expect(describeBackup(RUNNING)).toEqual({
      title: "Backing up 10 of 40 files…",
      detail: "Encrypted copies. Only what changed is copied.",
      ratio: 0.25,
    });
  });

  it("says the backup finished once it stopped", () => {
    expect(describeBackup({ ...RUNNING, running: false }).title).toBe("Backup finished");
  });
});

describe("checkedMessage", () => {
  it.each([
    [1, "Checked 1 file. Nothing is damaged or missing."],
    [1284, "Checked 1,284 files. Nothing is damaged or missing."],
  ])("tells %s checked files as %s", (files: number, expected: string) => {
    expect(checkedMessage(files)).toBe(expected);
  });
});

describe("backedUpMessage", () => {
  it.each([
    [0, "Backed up 0 files. The copy opens with your password."],
    [1, "Backed up 1 file. The copy opens with your password."],
  ])("tells %s backed up files as %s", (files: number, expected: string) => {
    expect(backedUpMessage(files)).toBe(expected);
  });
});
