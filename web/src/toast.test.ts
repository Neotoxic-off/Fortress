import { describe, expect, it } from "vitest";

import { NoticeBoard, type NoticeChange } from "./toast.js";

describe("NoticeBoard", () => {
  it("keeps a notice until it is cleared", () => {
    const board: NoticeBoard<string> = new NoticeBoard<string>();
    board.show("stale-backup", "first");

    expect([board.clear("stale-backup"), board.clear("stale-backup")]).toEqual([
      "first",
      undefined,
    ]);
  });

  it("replaces the notice of the same topic instead of stacking a copy", () => {
    const board: NoticeBoard<string> = new NoticeBoard<string>();

    expect([board.show("stale-backup", "first"), board.show("stale-backup", "second")]).toEqual([
      undefined,
      "first",
    ]);
    expect(board.clear("stale-backup")).toBe("second");
  });

  it("keeps each topic apart", () => {
    const board: NoticeBoard<string> = new NoticeBoard<string>();
    board.show("stale-backup", "backup");
    board.show("unconfirmed-recovery-key", "key");

    expect(board.clear("unconfirmed-recovery-key")).toBe("key");
    expect(board.clear("stale-backup")).toBe("backup");
  });

  it("hides every notice off the app screen and drops those the status reports again", () => {
    const board: NoticeBoard<string> = new NoticeBoard<string>();
    board.show("stale-backup", "backup");
    board.show("unconfirmed-recovery-key", "key");

    const change: NoticeChange<string> = board.setOnApp(false);

    expect(change).toEqual({ dropped: ["backup"], kept: ["key"] });
    expect(board.visible).toBe(false);
    expect(board.clear("stale-backup")).toBeUndefined();
  });

  it("shows the kept notices again back on the app screen", () => {
    const board: NoticeBoard<string> = new NoticeBoard<string>();
    board.show("unconfirmed-recovery-key", "key");
    board.setOnApp(false);

    const change: NoticeChange<string> = board.setOnApp(true);

    expect(change).toEqual({ dropped: [], kept: ["key"] });
    expect(board.visible).toBe(true);
  });

  it("clears nothing when no notice is shown", () => {
    const board: NoticeBoard<string> = new NoticeBoard<string>();

    expect(board.clear("unconfirmed-recovery-key")).toBeUndefined();
  });
});
