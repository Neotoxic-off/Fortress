import { describe, expect, it } from "vitest";

import {
  applyBackgroundMotion,
  DEFAULT_THEME,
  THEME_LABELS,
  THEMES,
  type ThemeName,
} from "./theme.js";

describe("themes", () => {
  it("default to graphite", () => {
    expect(DEFAULT_THEME).toBe("graphite");
  });

  it("each have a label", () => {
    expect(THEMES.map((name: ThemeName) => THEME_LABELS[name])).toEqual([
      "Graphite",
      "Ink",
      "Slate",
      "Midnight",
      "Rose",
      "Sage",
      "Forest",
      "Bordeaux",
      "Terminal",
      "Paper",
      "Sepia",
      "Porcelain",
      "Contrast",
      "New Year",
      "Valentine",
      "Blossom",
      "Easter",
      "Summer",
      "Birthday",
      "Autumn",
      "Halloween",
      "Christmas",
    ]);
  });

  it.each<[boolean, boolean]>([
    [true, false],
    [false, true],
  ])(
    "mark <html> still when the background is animated: %s",
    (animated: boolean, still: boolean) => {
      const calls: [string, boolean | undefined][] = [];
      const root: Pick<Element, "toggleAttribute"> = {
        toggleAttribute: (name: string, force?: boolean): boolean => {
          calls.push([name, force]);
          return force ?? false;
        },
      };
      applyBackgroundMotion(animated, root);
      expect(calls).toEqual([["data-still-background", still]]);
    },
  );
});
