import { describe, expect, it } from "vitest";

import { versionLabel } from "./version.js";

describe("versionLabel", () => {
  it.each<[string | undefined, string]>([
    ["0.1.0 (ab7bb35)", "Fortress 0.1.0 (ab7bb35)"],
    ["", "Fortress"],
    [undefined, "Fortress"],
  ])("labels %j as %j", (version: string | undefined, label: string): void => {
    expect(versionLabel(version)).toBe(label);
  });
});
