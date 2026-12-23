import { describe, expect, it, type Mock, vi } from "vitest";

import type { ImportProgress } from "./schema.js";
import {
  describeShare,
  lockThenHide,
  oneAtATime,
  sharedFolderName,
  sharedMessage,
} from "./share.js";

const RUNNING: ImportProgress = {
  running: true,
  totalFiles: 5,
  doneFiles: 2,
  totalBytes: 400,
  doneBytes: 100,
  current: "beach.jpg",
  failures: [],
  cancelled: false,
  duplicates: 0,
  skipped: 0,
  repaired: 0,
};

describe("sharedFolderName", () => {
  it.each([
    [new Date(2026, 11, 21, 23, 59), "Shared – 2026-12-21"],
    [new Date(2027, 0, 5, 0, 0), "Shared – 2027-01-05"],
  ])("names the folder after the local date %s", (date: Date, expected: string) => {
    expect(sharedFolderName(date)).toBe(expected);
  });
});

describe("describeShare", () => {
  it.each([
    [true, "Sealing 2 of 5 files…"],
    [false, "Opening 2 of 5 files…"],
  ])("counts the files while running (sealing: %s)", (sealing: boolean, title: string) => {
    expect(describeShare(sealing, RUNNING)).toMatchObject({ title, ratio: 0.25 });
  });

  it.each([
    [true, "Share package sealed"],
    [false, "Share package opened"],
  ])("says the job ended once it stopped (sealing: %s)", (sealing: boolean, title: string) => {
    expect(describeShare(sealing, { ...RUNNING, running: false }).title).toBe(title);
  });
});

describe("sharedMessage", () => {
  it.each([
    [true, 1, "Sealed 1 file into a share package."],
    [false, 5, "Added 5 files from the share package."],
  ])("says what was done (sealing: %s)", (sealing: boolean, files: number, expected: string) => {
    expect(sharedMessage(sealing, { ...RUNNING, totalFiles: files })).toBe(expected);
  });
});

describe("lockThenHide", () => {
  it("keeps the passphrase when the server refuses the lock", async () => {
    const hide: Mock<() => void> = vi.fn<() => void>();
    const refused: Promise<void> = lockThenHide(() => Promise.reject(new Error("Wait")), hide);

    await expect(refused).rejects.toThrow("Wait");
    expect(hide).not.toHaveBeenCalled();
  });

  it("hides the passphrase once the vault locked", async () => {
    const hide: Mock<() => void> = vi.fn<() => void>();

    await lockThenHide(() => Promise.resolve(), hide);

    expect(hide).toHaveBeenCalledOnce();
  });
});

describe("oneAtATime", () => {
  it("ignores a second call while the first one runs, then accepts the next", async () => {
    let finish: () => void = () => undefined;
    const run: Mock<() => Promise<void>> = vi.fn<() => Promise<void>>(
      () =>
        new Promise<void>((resolve: () => void) => {
          finish = resolve;
        }),
    );
    const once: () => Promise<void> = oneAtATime(run);

    const first: Promise<void> = once();
    await once();
    finish();
    await first;
    const third: Promise<void> = once();
    finish();
    await third;

    expect(run).toHaveBeenCalledTimes(2);
  });
});
