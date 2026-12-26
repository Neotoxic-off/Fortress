import { describe, expect, it } from "vitest";
import { drawnElements } from "./drawing.js";

describe("drawnElements", () => {
  it("counts each use as what it draws", () => {
    const xml: string = `<svg><g id="a"><path/><path/></g><use href="#a"/><use xlink:href="#a"/></svg>`;
    // svg, g, two paths and two uses, then the group of three twice more.
    expect(drawnElements(xml)).toBe(12);
  });

  it("sees a few lines that would draw billions of shapes", () => {
    const levels: string[] = Array.from({ length: 40 }, (_: unknown, level: number) => {
      const next: string = `<use href="#s${String(level + 1)}"/>`;
      return `<g id="s${String(level)}">${next}${next}</g>`;
    });
    expect(drawnElements(`<svg>${levels.join("")}<g id="s40"/></svg>`)).toBeGreaterThan(1e12);
  });

  it.each([
    ["a shape that draws itself", `<svg><g id="a"><use href="#a"/></g></svg>`],
    [
      "shapes nested without end",
      Array.from({ length: 200 }, (_: unknown, at: number) => `<g id="n${String(at)}">`).join(""),
    ],
  ])("never ends for %s", (_: string, xml: string) => {
    expect(drawnElements(xml)).toBe(Infinity);
  });

  it.each(["", "not a drawing", `<svg><use href="#gone"/><use/></svg></svg></svg>`])(
    "survives %j",
    (xml: string) => {
      expect(drawnElements(xml)).toBeLessThan(5);
    },
  );
});
