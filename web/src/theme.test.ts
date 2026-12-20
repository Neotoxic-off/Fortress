import { describe, expect, it } from "vitest";

import { DEFAULT_THEME, THEME_LABELS, THEMES, type ThemeName } from "./theme.js";

describe("themes", () => {
  it("default to graphite", () => {
    expect(DEFAULT_THEME).toBe("graphite");
  });

  it("each have a label", () => {
    expect(THEMES.map((name: ThemeName) => THEME_LABELS[name])).toEqual([
      "Graphite",
      "Rose",
      "Midnight",
      "Sage",
    ]);
  });
});
