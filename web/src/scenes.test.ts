import { describe, expect, it } from "vitest";
import {
  type Bursts,
  burstAt,
  type Drift,
  driftAt,
  type Layer,
  particleCount,
  type Placed,
  type Scene,
  type SceneChoice,
  SCENES,
  type SceneName,
  sceneOf,
  type Size,
  wrap,
} from "./scenes.js";
import type { ThemeName } from "./theme.js";

const AREA: Size = { width: 1280, height: 820 };
const MOMENTS: readonly number[] = [0, 0.5, 21.5, 3600, 1_000_000];
const LAYERS: [SceneName, Layer][] = Object.entries(SCENES).flatMap(
  ([name, scene]: [string, Scene]) =>
    scene.layers.map((layer: Layer): [SceneName, Layer] => [name as SceneName, layer]),
);

function isDrift(entry: [SceneName, Layer]): entry is [SceneName, Drift] {
  return entry[1].kind === "drift";
}

function isBursts(entry: [SceneName, Layer]): entry is [SceneName, Bursts] {
  return entry[1].kind === "bursts";
}

describe("sceneOf", () => {
  it.each<[SceneChoice, ThemeName, SceneName]>([
    ["theme", "christmas", "christmas"],
    ["theme", "graphite", "none"],
    ["none", "christmas", "none"],
    ["rain", "graphite", "rain"],
  ])(
    "%s over the %s theme shows %s",
    (choice: SceneChoice, theme: ThemeName, expected: SceneName) => {
      expect(sceneOf(choice, theme)).toBe(expected);
    },
  );
});

describe("wrap", () => {
  it.each([
    [50, 50],
    [111, -9],
    [-11, 109],
    [1211, 1211 - 1200],
  ])("brings %d back to %d in a length of 100", (value: number, expected: number) => {
    expect(wrap(value, 100, 10)).toBeCloseTo(expected, 6);
  });
});

describe("driftAt", () => {
  it.each(LAYERS.filter(isDrift))(
    "keeps the particles of %s near the window and visible",
    (_name: SceneName, layer: Drift) => {
      const count: number = particleCount(layer, AREA);
      const placed: Placed[] = MOMENTS.flatMap((moment: number) =>
        Array.from({ length: count }, (_: unknown, index: number) =>
          driftAt(layer, index, moment, AREA),
        ),
      );
      const margin: number = layer.size[1] + layer.sway;
      expect(count).toBeGreaterThan(0);
      for (const { x, y, size, alpha } of placed) {
        expect(x).toBeGreaterThanOrEqual(-margin);
        expect(x).toBeLessThanOrEqual(AREA.width + margin);
        expect(y).toBeGreaterThanOrEqual(-margin);
        expect(y).toBeLessThanOrEqual(AREA.height + margin);
        expect(size).toBeGreaterThan(0);
        expect(alpha).toBeGreaterThanOrEqual(0);
        expect(alpha).toBeLessThanOrEqual(1);
      }
    },
  );

  it("moves a particle a little from one frame to the next", () => {
    const [layer]: readonly Layer[] = SCENES.snow.layers;
    if (layer?.kind !== "drift") throw new Error("Snow has no particles.");
    const before: Placed = driftAt(layer, 3, 10, AREA);
    const after: Placed = driftAt(layer, 3, 10.032, AREA);
    expect(Math.abs(after.y - before.y)).toBeLessThan(3);
    expect(after.y).not.toBe(before.y);
  });
});

describe("particleCount", () => {
  it("stays bounded on a very large window", () => {
    const [layer]: readonly Layer[] = SCENES.stars.layers;
    if (layer?.kind !== "drift") throw new Error("Stars has no particles.");
    expect(particleCount(layer, { width: 20_000, height: 20_000 })).toBe(layer.count * 3);
    expect(particleCount(layer, { width: 0, height: 0 })).toBe(0);
  });
});

describe("burstAt", () => {
  it.each(LAYERS.filter(isBursts))(
    "opens the shells of %s, then lets them fade",
    (_name: SceneName, layer: Bursts) => {
      const early: Placed[] = burstAt(layer, 0, layer.period * 0.05, AREA);
      const late: Placed[] = burstAt(layer, 0, layer.period * 0.5, AREA);
      expect(early).toHaveLength(layer.sparks);
      expect(early[0]?.alpha ?? 0).toBeGreaterThan(late[0]?.alpha ?? 1);
      expect(burstAt(layer, 0, layer.period * 0.9, AREA)).toEqual([]);
    },
  );
});
