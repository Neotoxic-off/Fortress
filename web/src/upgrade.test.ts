import { describe, expect, it } from "vitest";

import { type UpgradeChoice, type UpgradeRow, upgradeChoice, upgradeRow } from "./upgrade.js";

describe("upgradeRow", () => {
  it.each<[string, boolean, boolean, UpgradeRow]>([
    ["a locked vault", false, false, "hidden"],
    ["a vault of format 1", true, false, "offered"],
    ["a vault of format 2", true, true, "upgraded"],
  ])(
    "for %s is %s",
    (_case: string, unlocked: boolean, logFormat: boolean, expected: UpgradeRow) => {
      expect(upgradeRow({ unlocked, logFormat })).toBe(expected);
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
