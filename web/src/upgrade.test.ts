import { describe, expect, it } from "vitest";

import { type UpgradeChoice, canUpgrade, upgradeChoice } from "./upgrade.js";

describe("canUpgrade", () => {
  it.each<[string, boolean, boolean, boolean]>([
    ["a locked vault", false, false, false],
    ["a vault of format 1", true, false, true],
    ["a vault of format 2", true, true, false],
  ])("for %s is %s", (_case: string, unlocked: boolean, logFormat: boolean, expected: boolean) => {
    expect(canUpgrade({ unlocked, logFormat })).toBe(expected);
  });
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
