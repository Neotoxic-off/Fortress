import { describe, expect, it } from "vitest";

import {
  AwakeKeeper,
  currentTab,
  firstToClose,
  hexColor,
  type Point,
  swipeStep,
  type Tab,
  type TabState,
} from "./phone.js";

const FILES: TabState = { browsing: false, passwordsShown: false, photosShown: false };

describe("currentTab", () => {
  it.each<[Tab, Partial<TabState>]>([
    ["files", {}],
    ["photos", { photosShown: true }],
    ["passwords", { passwordsShown: true, photosShown: true }],
    ["browse", { browsing: true, passwordsShown: true }],
  ])("is %s", (tab: Tab, state: Partial<TabState>) => {
    expect(currentTab({ ...FILES, ...state })).toBe(tab);
  });
});

describe("swipeStep", () => {
  it.each<[string, Point, -1 | 0 | 1]>([
    ["goes on when the finger moves left", { x: -60, y: 10 }, 1],
    ["goes back when the finger moves right", { x: 60, y: -30 }, -1],
    ["ignores a short move", { x: 59, y: 0 }, 0],
    ["ignores a slanted move", { x: 80, y: 41 }, 0],
  ])("%s", (_case: string, to: Point, expected: -1 | 0 | 1) => {
    expect(swipeStep({ x: 0, y: 0 }, to)).toBe(expected);
  });
});

describe("firstToClose", () => {
  it("stops at the first step that closed something", () => {
    const ran: string[] = [];
    const step =
      (name: string, closes: boolean): (() => boolean) =>
      (): boolean => {
        ran.push(name);
        return closes;
      };
    expect(firstToClose([step("menu", false), step("viewer", true), step("pane", true)])).toBe(
      true,
    );
    expect(ran).toEqual(["menu", "viewer"]);
  });

  it("is false when nothing was open", () => {
    expect(firstToClose([(): boolean => false])).toBe(false);
  });
});

describe("AwakeKeeper", () => {
  it("tells once when the first work starts and once when the last ends", () => {
    const told: boolean[] = [];
    const keeper: AwakeKeeper = new AwakeKeeper((on: boolean): void => {
      told.push(on);
    });
    keeper.set("sync", false);
    keeper.set("import", true);
    keeper.set("sync", true);
    keeper.set("import", false);
    keeper.set("sync", false);
    expect(told).toEqual([true, false]);
  });
});

describe("hexColor", () => {
  it.each<[string, string | null]>([
    ["rgb(28, 28, 30)", "#1c1c1e"],
    ["rgb(255, 0, 9)", "#ff0009"],
    ["rgba(0, 0, 0, 0)", null],
  ])("reads %s", (computed: string, expected: string | null) => {
    expect(hexColor(computed)).toBe(expected);
  });
});
