import { describe, expect, it } from "vitest";

import {
  clampPan,
  clampScale,
  fingersOf,
  FIT,
  toggledScale,
  wheelFactor,
  zoomAt,
  type Frame,
  type Point,
  type Zoom,
} from "./zoom.js";

/** An 800 x 600 photo fitted in a 1000 x 600 stage. */
const frame: Frame = { photo: { width: 800, height: 600 }, view: { width: 1000, height: 600 } };

describe("fingersOf", () => {
  it("tells how far apart two fingers are, and what is between them", () => {
    const fingers: readonly { clientX: number; clientY: number }[] = [
      { clientX: 10, clientY: 20 },
      { clientX: 40, clientY: 60 },
    ];
    expect(fingersOf(fingers)).toEqual({ apart: 50, middle: { clientX: 25, clientY: 40 } });
  });

  it("is null for a single finger", () => {
    expect(fingersOf([{ clientX: 10, clientY: 20 }])).toBeNull();
  });
});

describe("zoomAt", () => {
  it.each<[string, Zoom, number, Point, Zoom]>([
    ["doubles around the center", FIT, 2, { x: 0, y: 0 }, { scale: 2, x: 0, y: 0 }],
    ["keeps a corner point in place", FIT, 2, { x: 100, y: 50 }, { scale: 2, x: -100, y: -50 }],
    [
      "zooms out around the same point",
      { scale: 2, x: -100, y: -50 },
      1,
      { x: 100, y: 50 },
      { scale: 1, x: 0, y: 0 },
    ],
  ])("%s", (_case: string, zoom: Zoom, scale: number, point: Point, expected: Zoom) => {
    expect(zoomAt(zoom, scale, point)).toEqual(expected);
  });

  it("leaves the photo point under the pointer where it was", () => {
    const point: { x: number; y: number } = { x: 120, y: -40 };
    const before: Zoom = { scale: 1.5, x: 30, y: 10 };

    const after: Zoom = zoomAt(before, 3, point);

    const photoPoint = (zoom: Zoom): Point => ({
      x: (point.x - zoom.x) / zoom.scale,
      y: (point.y - zoom.y) / zoom.scale,
    });
    expect(photoPoint(after)).toEqual(photoPoint(before));
  });
});

describe("clampScale", () => {
  it.each<[number, number, number]>([
    [0.5, 8, 1],
    [1, 8, 1],
    [3, 8, 3],
    [20, 8, 8],
    [20, 12, 12],
    [3, 0.5, 1],
  ])("clamps %s under the limit %s to %s", (scale: number, limit: number, expected: number) => {
    expect(clampScale(scale, limit)).toBe(expected);
  });
});

describe("clampPan", () => {
  it.each<[string, Zoom, Zoom]>([
    ["centers the fitted photo", { scale: 1, x: 50, y: -30 }, { scale: 1, x: 0, y: 0 }],
    [
      "lets a zoomed photo move within its overflow",
      { scale: 2, x: 250, y: -100 },
      { scale: 2, x: 250, y: -100 },
    ],
    [
      "stops a zoomed photo at its edges",
      { scale: 2, x: 900, y: -900 },
      { scale: 2, x: 300, y: -300 },
    ],
    [
      "keeps an axis that still fits centered",
      { scale: 1.2, x: 40, y: 40 },
      { scale: 1.2, x: 0, y: 40 },
    ],
  ])("%s", (_case: string, zoom: Zoom, expected: Zoom) => {
    expect(clampPan(zoom, frame)).toEqual(expected);
  });
});

describe("toggledScale", () => {
  it.each<[string, number, number, number]>([
    ["goes to 100% from fit", 1, 3.5, 3.5],
    ["goes back to fit when zoomed", 2, 3.5, 1],
    ["stays at fit for a photo smaller than the stage", 1, 1, 1],
  ])("%s", (_case: string, scale: number, actual: number, expected: number) => {
    expect(toggledScale(scale, actual)).toBe(expected);
  });
});

describe("wheelFactor", () => {
  it.each<[string, number, number]>([
    ["zooms in when the wheel turns up", -100, 1],
    ["zooms out when the wheel turns down", 100, -1],
    ["does nothing without travel", 0, 0],
  ])("%s", (_case: string, deltaY: number, direction: number) => {
    expect(Math.sign(wheelFactor(deltaY) - 1)).toBe(direction);
  });

  it("undoes a turn with the opposite turn", () => {
    expect(wheelFactor(120) * wheelFactor(-120)).toBeCloseTo(1);
  });
});
