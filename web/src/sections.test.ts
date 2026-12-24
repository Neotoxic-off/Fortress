import { describe, expect, it } from "vitest";

import {
  parseSection,
  sectionForKey,
  SETTINGS_SECTIONS,
  type SettingsSection,
} from "./sections.js";

describe("SETTINGS_SECTIONS", () => {
  it("lists the menu in its order", () => {
    expect(SETTINGS_SECTIONS).toEqual([
      "appearance",
      "privacy",
      "explorer",
      "security",
      "vault",
      "devices",
      "updates",
      "about",
    ]);
  });
});

describe("parseSection", () => {
  it.each<[string | undefined, SettingsSection | null]>([
    ["appearance", "appearance"],
    ["vault", "vault"],
    ["about", "about"],
    ["Vault", null],
    ["", null],
    [undefined, null],
  ])("reads %j as %j", (value: string | undefined, expected: SettingsSection | null) => {
    expect(parseSection(value)).toBe(expected);
  });
});

describe("sectionForKey", () => {
  it.each<[SettingsSection, string, SettingsSection | null]>([
    ["appearance", "ArrowDown", "privacy"],
    ["updates", "ArrowDown", "about"],
    ["about", "ArrowDown", "appearance"],
    ["privacy", "ArrowUp", "appearance"],
    ["appearance", "ArrowUp", "about"],
    ["vault", "Home", "appearance"],
    ["vault", "End", "about"],
    ["about", "End", "about"],
    ["vault", "ArrowLeft", null],
    ["vault", "Enter", null],
    ["vault", "a", null],
  ])(
    "moves from %s with %s to %s",
    (current: SettingsSection, key: string, expected: SettingsSection | null) => {
      expect(sectionForKey(current, key)).toBe(expected);
    },
  );
});
