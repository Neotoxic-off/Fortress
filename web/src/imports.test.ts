import { describe, expect, it, type Mock, vi } from "vitest";

import {
  agreeToFirstImport,
  baseName,
  cancelState,
  type CancelState,
  detailWithTime,
  duplicatesQuestion,
  exportedMessage,
  finishedMessage,
  importedMessage,
  sharedImportMessage,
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

describe("detailWithTime", () => {
  it.each([
    ["", "2.0 GB of 4.0 GB"],
    ["About 2 minutes left", "About 2 minutes left · 2.0 GB of 4.0 GB"],
  ])("with %j left", (left: string, expected: string) => {
    expect(detailWithTime("2.0 GB of 4.0 GB", left)).toBe(expected);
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
  it.each<[string, number, number, string]>([
    ["every file as moved in", 3, 0, "3 items are now in Fortress. The originals were erased."],
    ["one file in the singular", 1, 0, "1 item is now in Fortress. The original was erased."],
    [
      "skipped duplicates apart",
      3,
      1,
      "2 items are now in Fortress. The originals were erased. 1 file already in the vault, skipped.",
    ],
    ["an import of only duplicates", 3, 3, "3 files already in the vault, skipped."],
    ["an import that did nothing", 0, 0, "Nothing was imported."],
  ])("tells %s", (_: string, doneFiles: number, skipped: number, expected: string): void => {
    expect(importedMessage({ ...FINISHED, doneFiles, skipped })).toBe(expected);
  });
});

describe("sharedImportMessage", () => {
  it.each<[number, string]>([
    [2, "2 items were added. Originals put in a shared folder stay on this device, unencrypted."],
    [1, "1 item was added. Originals put in a shared folder stay on this device, unencrypted."],
    [0, "Nothing was imported."],
  ])("tells what became of %i files", (doneFiles: number, expected: string) => {
    expect(sharedImportMessage({ ...FINISHED, doneFiles, skipped: 0 })).toBe(expected);
  });
});

describe("agreeToFirstImport", () => {
  it.each<[string, boolean, boolean, boolean, number, number]>([
    ["goes on without asking once explained", true, false, true, 0, 0],
    ["asks first, then goes on and remembers", false, true, true, 1, 1],
    ["asks first and stops on Cancel without remembering", false, false, false, 1, 0],
  ])(
    "%s",
    async (
      _: string,
      explained: boolean,
      answer: boolean,
      expected: boolean,
      asked: number,
      remembered: number,
    ): Promise<void> => {
      const ask: Mock<() => Promise<boolean>> = vi.fn(() => Promise.resolve(answer));
      const remember: Mock<() => Promise<void>> = vi.fn(() => Promise.resolve());

      const agreed: boolean = await agreeToFirstImport(explained, ask, remember);

      expect([agreed, ask.mock.calls.length, remember.mock.calls.length]).toEqual([
        expected,
        asked,
        remembered,
      ]);
    },
  );

  it("does not go on when remembering fails", async () => {
    const failed: Error = new Error("save failed");

    const agreeing: Promise<boolean> = agreeToFirstImport(
      false,
      () => Promise.resolve(true),
      () => Promise.reject(failed),
    );

    await expect(agreeing).rejects.toBe(failed);
  });
});
