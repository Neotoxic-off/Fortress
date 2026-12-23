import { describe, expect, it } from "vitest";

import {
  baseName,
  cancelState,
  type CancelState,
  duplicatesQuestion,
  exportedMessage,
  finishedMessage,
  importedMessage,
  type PanelCopy,
  showsCancelReply,
  stopJob,
} from "./imports.js";
import { describeExport } from "./model.js";
import type { ImportProgress } from "./schema.js";

const FINISHED: ImportProgress = {
  running: false,
  totalFiles: 3,
  doneFiles: 3,
  totalBytes: 300,
  doneBytes: 300,
  current: null,
  failures: [],
  cancelled: false,
  duplicates: 0,
  skipped: 0,
  repaired: 0,
};

const EXPORT_COPY: PanelCopy = {
  describe: describeExport,
  done: (progress: ImportProgress): string => exportedMessage(progress.doneFiles),
  failedTitle: "Some items weren’t exported as asked",
};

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

describe("cancelState", () => {
  it.each<[string, Partial<ImportProgress>, CancelState]>([
    ["running", { running: true }, { hidden: false, disabled: false }],
    [
      "stopping after a cancel",
      { running: true, cancelled: true },
      { hidden: false, disabled: true },
    ],
    ["finished", {}, { hidden: true, disabled: false }],
    ["cancelled", { cancelled: true }, { hidden: true, disabled: true }],
  ])(
    "shows the Cancel button of a job %s",
    (_case: string, fields: Partial<ImportProgress>, expected: CancelState) => {
      expect(cancelState({ ...FINISHED, ...fields })).toEqual(expected);
    },
  );
});

describe("finishedMessage", () => {
  it.each<[string, boolean, string]>([
    ["a finished job as done", false, "Exported 3 files."],
    ["a cancelled job as cancelled", true, "Export cancelled. Exported 3 files."],
  ])("tells %s", (_case: string, cancelled: boolean, expected: string) => {
    expect(finishedMessage(EXPORT_COPY, { ...FINISHED, cancelled })).toBe(expected);
  });
});

describe("stopJob", () => {
  it("leaves a job the panel does not follow alone", async () => {
    const calls: string[] = [];
    await stopJob(
      false,
      () => {
        calls.push("cancel");
        return Promise.resolve();
      },
      Promise.resolve(),
    );
    expect(calls).toEqual([]);
  });

  it("cancels a followed job and settles only once it has ended", async () => {
    const calls: string[] = [];
    let end = (): void => undefined;
    const ended: Promise<void> = new Promise<void>((resolve: () => void) => {
      end = resolve;
    });
    const stopping: Promise<number> = stopJob(
      true,
      () => {
        calls.push("cancel");
        return Promise.resolve();
      },
      ended,
    ).then(() => calls.push("stopped"));
    await Promise.resolve();
    await Promise.resolve();
    calls.push("ended");
    end();
    await stopping;
    expect(calls).toEqual(["cancel", "ended", "stopped"]);
  });
});

describe("showsCancelReply", () => {
  it.each<[string, boolean, boolean, boolean]>([
    ["while the panel follows a running job", true, true, true],
    ["once the panel finished following the job", false, true, false],
    ["when the job already ended", true, false, false],
  ])(
    "decides a Cancel reply %s",
    (_case: string, following: boolean, running: boolean, shows: boolean) => {
      expect(showsCancelReply(following, { ...FINISHED, running, cancelled: true })).toBe(shows);
    },
  );
});

describe("duplicatesQuestion", () => {
  it.each<[string, number, string | null]>([
    ["nothing while no file is a duplicate", 0, null],
    ["one file in the singular", 1, "1 of these files is already in the vault."],
    ["several files in the plural", 3, "3 of these files are already in the vault."],
  ])("asks %s", (_: string, duplicates: number, question: string | null): void => {
    expect(duplicatesQuestion({ ...FINISHED, running: true, duplicates })).toBe(question);
  });
});

describe("importedMessage", () => {
  it.each<[string, number, string]>([
    ["every file as encrypted", 0, "Encrypted 3 items into your vault."],
    [
      "skipped duplicates apart",
      1,
      "Encrypted 2 items into your vault. 1 file already in the vault, skipped.",
    ],
    ["an import of only duplicates", 3, "3 files already in the vault, skipped."],
  ])("tells %s", (_: string, skipped: number, expected: string): void => {
    expect(importedMessage({ ...FINISHED, skipped })).toBe(expected);
  });
});
