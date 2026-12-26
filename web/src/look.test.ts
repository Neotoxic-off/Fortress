import { describe, expect, it } from "vitest";
import lookCss from "../css/look.css?raw";
import {
  applyLook,
  DEFAULT_LOOK,
  LOOK_KEYS,
  LOOK_LABELS,
  lookChoices,
  type LookKey,
} from "./look.js";

describe("the look", () => {
  it("starts with the theme as it is", () => {
    expect(new Set(Object.values(DEFAULT_LOOK))).toEqual(new Set(["theme"]));
    expect(Object.keys(DEFAULT_LOOK).sort()).toEqual([...LOOK_KEYS].sort());
  });

  it.each([...LOOK_KEYS])(
    "offers the theme first for %s, and labels every choice",
    (key: LookKey) => {
      expect(lookChoices(key)[0]).toBe("theme");
      expect(Object.values(LOOK_LABELS[key])).not.toContain("");
    },
  );

  it.each(LOOK_KEYS.filter((key: LookKey) => key !== "scene"))(
    "has styles for every choice of %s",
    (key: LookKey) => {
      const missing: string[] = lookChoices(key).filter(
        (choice: string) =>
          choice !== "theme" && !lookCss.includes(`:root[data-look-${key}="${choice}"]`),
      );
      expect(missing).toEqual([]);
    },
  );

  it("marks <html> with each choice", () => {
    const root: { dataset: DOMStringMap } = { dataset: {} };
    applyLook({ ...DEFAULT_LOOK, accent: "teal" }, root);
    expect(root.dataset["lookAccent"]).toBe("teal");
    expect(root.dataset["lookShape"]).toBe("theme");
  });
});
