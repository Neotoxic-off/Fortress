import { describe, expect, it } from "vitest";

import { type UpgradeChoice, type UpgradeRow, upgradeChoice, upgradeRow } from "./upgrade.js";

describe("upgradeRow", () => {
  it.each<[string, boolean, boolean, boolean, UpgradeRow]>([
    ["a locked vault", false, true, false, "hidden"],
    ["a vault of format 1 without the opt-in", true, false, false, "hidden"],
    ["a vault of format 1 with the opt-in", true, true, false, "offered"],
    ["a vault of format 2 with the opt-in", true, true, true, "upgraded"],
    ["a vault of format 2 without the opt-in", true, false, true, "upgraded"],
  ])(
    "for %s is %s",
    (
      _case: string,
      unlocked: boolean,
      format2Preview: boolean,
      logFormat: boolean,
      expected: UpgradeRow,
    ) => {
      expect(upgradeRow({ unlocked, format2Preview, logFormat })).toBe(expected);
    },
  );
});

describe("upgradeChoice", () => {
  it.each<[string, UpgradeChoice]>([
    ["backup", "backup"],
    ["upgrade", "upgrade"],
    ["cancel", "cancel"],
    ["", "cancel"],
    ["confirm", "cancel"],
  ])("reads %j as %s", (returnValue: string, expected: UpgradeChoice) => {
    expect(upgradeChoice(returnValue)).toBe(expected);
  });
});
