import { describe, expect, it } from "vitest";

import { recentShortcutsMessage, removedShortcutsMessage } from "./recent.js";

describe("recentShortcutsMessage", () => {
  it.each([
    [1, "1 shortcut"],
    [12, "12 shortcuts"],
  ])("counts %s shortcuts and names what is not covered", (count: number, counted: string) => {
    expect(recentShortcutsMessage(count)).toBe(
      `Windows Recent still lists ${counted} to the originals you imported. Jump lists and the thumbnail cache are not covered.`,
    );
  });
});

describe("removedShortcutsMessage", () => {
  it("counts the shortcuts removed", () => {
    expect(removedShortcutsMessage(3)).toBe("Removed 3 shortcuts from Windows Recent.");
  });
});
