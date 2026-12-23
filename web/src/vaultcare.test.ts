import { describe, expect, it } from "vitest";

import type { ImportProgress } from "./schema.js";
import {
  backedUpMessage,
  backupDue,
  checkedMessage,
  describeBackup,
  describeCheck,
  describeRekey,
  describeRepair,
  lastBackupLabel,
  REKEYED_ADVICE,
  rekeyedAdvice,
  rekeyedMessage,
  repairedMessage,
} from "./vaultcare.js";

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
  repaired: 0,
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

describe("describeRepair", () => {
  it.each<[string, boolean, string]>([
    ["counts the files checked while running", true, "Repairing: 10 of 40 files checked…"],
    ["says the repair finished once it stopped", false, "Repair finished"],
  ])("%s", (_: string, running: boolean, expected: string) => {
    expect(describeRepair({ ...RUNNING, running }).title).toBe(expected);
  });
});

describe("repairedMessage", () => {
  it.each([
    [0, "Checked 40 files. Nothing is damaged or missing."],
    [1, "Repaired 1 file from the backup."],
    [3, "Repaired 3 files from the backup."],
  ])("tells %s repaired files as %s", (repaired: number, expected: string) => {
    expect(repairedMessage({ ...RUNNING, running: false, repaired })).toBe(expected);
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

const DAY: number = 86_400;
const NOW: number = 1_800_000_000;

describe("lastBackupLabel", () => {
  it.each<[string, number | null, string]>([
    ["never", null, "Never backed up"],
    ["this morning", NOW - 3600, "Last backup: today"],
    ["a day ago", NOW - DAY, "Last backup: yesterday"],
    ["12 days ago", NOW - 12 * DAY - 5, "Last backup: 12 days ago"],
    ["a clock set back", NOW + DAY, "Last backup: today"],
  ])("tells a backup made %s", (_: string, lastBackup: number | null, expected: string) => {
    expect(lastBackupLabel(lastBackup, NOW)).toBe(expected);
  });
});

describe("backupDue", () => {
  it.each<[string, number | null, boolean, boolean]>([
    ["an empty vault never backed up", null, false, false],
    ["a vault with files never backed up", null, true, true],
    ["a backup exactly 14 days old", NOW - 14 * DAY, true, false],
    ["a backup 15 days old", NOW - 15 * DAY, true, true],
    ["a recent backup", NOW - DAY, true, false],
  ])("for %s is %s", (_: string, lastBackup: number | null, holdsFiles: boolean, due: boolean) => {
    expect(backupDue({ lastBackup, holdsFiles }, NOW)).toBe(due);
  });
});

describe("describeRekey", () => {
  it("counts the files re-encrypted while running", () => {
    expect(describeRekey(RUNNING)).toEqual({
      title: "Re-encrypting 10 of 40 files…",
      detail: "Keep your current recovery key until the re-key finishes.",
      ratio: 0.25,
    });
  });

  it("says the re-key finished once it stopped", () => {
    expect(describeRekey({ ...RUNNING, running: false }).title).toBe("Re-key finished");
  });
});

describe("rekeyedAdvice", () => {
  it("says to delete the old backup once every file was re-encrypted", () => {
    expect(rekeyedAdvice(0)).toBe(REKEYED_ADVICE);
  });

  it("says to keep the old backup while it may hold damaged files", () => {
    expect(rekeyedAdvice(1)).toContain("Keep your older backups until you got those files back");
  });
});

describe("rekeyedMessage", () => {
  it("counts the files re-encrypted", () => {
    expect(rekeyedMessage(2)).toBe("Re-encrypted 2 files with the new key.");
  });
});
