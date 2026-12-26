/**
 * The animated backgrounds. A particle has no state: where it is follows from its number and the
 * time, so a scene can be drawn at any moment, at any size, and stopped at no cost.
 */

import type { EffectName } from "./sprites.js";
import type { ThemeName } from "./theme.js";

export type SceneName =
  | "none"
  | "snow"
  | "christmas"
  | "fireworks"
  | "hearts"
  | "petals"
  | "easter"
  | "waves"
  | "leaves"
  | "halloween"
  | "party"
  | "stars"
  | "aurora"
  | "fireflies"
  | "rain";

/** "theme" shows the scene of the theme, if it has one. */
export type SceneChoice = "theme" | SceneName;

export const SCENE_LABELS: Readonly<Record<SceneChoice, string>> = {
  theme: "From the theme",
  none: "None",
  aurora: "Aurora",
  stars: "Stars",
  fireflies: "Fireflies",
  rain: "Rain",
  waves: "Waves",
  petals: "Petals",
  leaves: "Leaves",
  snow: "Snow",
  christmas: "Christmas",
  fireworks: "Fireworks",
  hearts: "Hearts",
  easter: "Easter",
  halloween: "Halloween",
  party: "Party",
};

const THEME_SCENES: Partial<Readonly<Record<ThemeName, SceneName>>> = {
  christmas: "christmas",
  newyear: "fireworks",
  valentine: "hearts",
  blossom: "petals",
  easter: "easter",
  summer: "waves",
  autumn: "leaves",
  halloween: "halloween",
  birthday: "party",
};

export function sceneOf(choice: SceneChoice, theme: ThemeName): SceneName {
  return choice === "theme" ? (THEME_SCENES[theme] ?? "none") : choice;
}

/** A least and a most value: each particle has its own in between. */
export type Range = readonly [number, number];

/** Particles that cross the window and come back on the other side. */
export interface Drift {
  readonly kind: "drift";
  /** Pictures of web/art, mixed; `effect` stands for one that is missing. */
  readonly art: readonly string[];
  readonly effect: EffectName;
  /** Colors on a dark theme and on a light one. */
  readonly dark: readonly string[];
  readonly light: readonly string[];
  /** For a window of a million pixels. */
  readonly count: number;
  readonly size: Range;
  readonly alpha: Range;
  /** Pixels a second to the right and down. */
  readonly right: Range;
  readonly down: Range;
  /** How far it swings to each side, in pixels, and how many times a minute. */
  readonly sway: number;
  readonly swings: number;
  /** Turns a minute. */
  readonly spin: number;
  /** How much of its opacity comes and goes, from 0 to 1. */
  readonly twinkle: number;
}

/** Shells that open one after another. */
export interface Bursts {
  readonly kind: "bursts";
  readonly dark: readonly string[];
  readonly light: readonly string[];
  readonly shells: number;
  readonly sparks: number;
  readonly radius: Range;
  /** Seconds from a shell to the next one at its place. */
  readonly period: number;
}

export type Layer = Drift | Bursts;

export interface Scene {
  /** Bands of light across the sky. */
  readonly aurora?: true;
  readonly layers: readonly Layer[];
}

export interface Size {
  readonly width: number;
  readonly height: number;
}

export interface Placed {
  readonly x: number;
  readonly y: number;
  readonly size: number;
  readonly angle: number;
  readonly alpha: number;
  /** Which of the layer's sprites and colors it takes. */
  readonly pick: number;
}

const CALM: Pick<Drift, "kind" | "art" | "effect" | "sway" | "swings" | "spin" | "twinkle"> = {
  kind: "drift",
  art: [],
  effect: "dot",
  sway: 0,
  swings: 0,
  spin: 0,
  twinkle: 0,
};

const SNOW: Drift = {
  ...CALM,
  art: ["flake-1", "flake-2", "flake-3"],
  dark: ["#ffffff", "#dcebff"],
  light: ["#8fb0d4", "#a9c3e0"],
  count: 70,
  size: [3, 14],
  alpha: [0.25, 0.7],
  right: [-6, 10],
  down: [14, 42],
  sway: 18,
  swings: 7,
  spin: 3,
};

const STARS: Drift = {
  ...CALM,
  dark: ["#ffffff", "#cfe0ff", "#ffe9c7"],
  light: ["#7a8fb5", "#9a86c0"],
  count: 110,
  size: [1.5, 6],
  alpha: [0.25, 0.8],
  right: [0.6, 2],
  down: [0, 0.4],
  twinkle: 0.8,
  swings: 9,
};

const PETALS: Drift = {
  ...CALM,
  art: ["petal-1", "petal-2"],
  dark: ["#ffc4d8", "#ffdce8", "#f79cbc"],
  light: ["#f29ab8", "#f7b7cc", "#e87fa3"],
  count: 34,
  size: [10, 20],
  alpha: [0.4, 0.8],
  right: [8, 30],
  down: [14, 34],
  sway: 30,
  swings: 8,
  spin: 9,
};

export const SCENES: Readonly<Record<SceneName, Scene>> = {
  none: { layers: [] },
  snow: { layers: [SNOW] },
  christmas: { layers: [SNOW] },
  fireworks: {
    layers: [
      { ...STARS, count: 40 },
      {
        kind: "bursts",
        dark: ["#ffd36b", "#ff8fa3", "#8fd3ff", "#c9a7ff", "#fff0c2"],
        light: ["#b8860b", "#c2405a", "#2f7fb5", "#7a4fc0"],
        shells: 4,
        sparks: 90,
        radius: [70, 170],
        period: 5,
      },
    ],
  },
  hearts: {
    layers: [
      {
        ...CALM,
        art: ["heart-1", "heart-2"],
        dark: ["#ff7d9c", "#ffb3c6", "#e0486c"],
        light: ["#e76f8d", "#f3a1b6", "#cf4a6b"],
        count: 30,
        size: [10, 30],
        alpha: [0.2, 0.55],
        right: [-3, 3],
        down: [-34, -12],
        sway: 16,
        swings: 9,
        twinkle: 0.2,
      },
    ],
  },
  petals: { layers: [PETALS] },
  easter: { layers: [{ ...PETALS, art: ["butterfly-1", "butterfly-2"], count: 9 }] },
  waves: {
    layers: [
      {
        ...CALM,
        art: ["bubble"],
        dark: ["#9fe3ff", "#d6f5ff"],
        light: ["#4aa3c7", "#6fbfd8"],
        count: 26,
        size: [6, 22],
        alpha: [0.2, 0.5],
        right: [-3, 3],
        down: [-30, -12],
        sway: 10,
        swings: 14,
      },
    ],
  },
  leaves: {
    layers: [
      {
        ...CALM,
        art: ["leaf-1", "leaf-2", "leaf-3"],
        dark: ["#e08a3c", "#c9562e", "#e3b341", "#a8442a"],
        light: ["#c96a1e", "#a8401c", "#c2901f", "#8c3a1c"],
        count: 28,
        size: [14, 28],
        alpha: [0.4, 0.85],
        right: [10, 36],
        down: [16, 40],
        sway: 36,
        swings: 7,
        spin: 8,
      },
    ],
  },
  halloween: {
    layers: [
      {
        ...CALM,
        art: ["bat"],
        dark: ["#c9b3e6"],
        light: ["#3b2a4d"],
        count: 8,
        size: [16, 40],
        alpha: [0.3, 0.7],
        right: [18, 52],
        down: [-3, 3],
        sway: 22,
        swings: 16,
      },
      {
        ...CALM,
        dark: ["#ff9a3d"],
        light: ["#d9691a"],
        count: 22,
        size: [2, 5],
        alpha: [0.3, 0.8],
        right: [-5, 5],
        down: [-26, -8],
        sway: 12,
        swings: 12,
        twinkle: 0.7,
      },
    ],
  },
  party: {
    layers: [
      {
        ...CALM,
        art: ["balloon-1", "balloon-2", "balloon-3"],
        dark: ["#ff8fa3", "#ffd36b", "#8fd3ff", "#b9f0b0", "#c9a7ff"],
        light: ["#e0526e", "#d99a1c", "#3a8fc4", "#4c9f45", "#8759c9"],
        count: 7,
        size: [46, 78],
        alpha: [0.35, 0.6],
        right: [-3, 3],
        down: [-28, -14],
        sway: 12,
        swings: 6,
      },
      {
        ...CALM,
        effect: "confetti",
        dark: ["#ff8fa3", "#ffd36b", "#8fd3ff", "#b9f0b0", "#c9a7ff"],
        light: ["#e0526e", "#d99a1c", "#3a8fc4", "#4c9f45", "#8759c9"],
        count: 46,
        size: [6, 12],
        alpha: [0.4, 0.85],
        right: [-8, 8],
        down: [18, 46],
        sway: 20,
        swings: 12,
        spin: 24,
      },
    ],
  },
  stars: { layers: [STARS] },
  aurora: { aurora: true, layers: [{ ...STARS, count: 60 }] },
  fireflies: {
    layers: [
      {
        ...CALM,
        effect: "glow",
        dark: ["#ffe58a", "#d9ff9c"],
        light: ["#d99a1c", "#8fa81c"],
        count: 26,
        size: [10, 24],
        alpha: [0.4, 0.95],
        right: [-9, 9],
        down: [-7, 7],
        sway: 34,
        swings: 5,
        twinkle: 0.95,
      },
    ],
  },
  rain: {
    layers: [
      {
        ...CALM,
        effect: "drop",
        dark: ["#a9c8ea"],
        light: ["#5f86ad"],
        count: 90,
        size: [14, 34],
        alpha: [0.15, 0.4],
        right: [-26, -20],
        down: [420, 640],
      },
    ],
  },
};

const SPIRAL: number = 0.618_033_988_75;
const MINUTE: number = 60;
const TURN: number = Math.PI * 2;
/** Pixels a second a spark has fallen after a second. */
const GRAVITY: number = 26;
const SPARK_SIZE: number = 16;
/** The part of its period a shell is seen. */
const BURST_PART: number = 0.55;
/** Shells open in the upper part of the window. */
const SKY: number = 0.6;

/** A number from 0 to 1 which looks random, always the same for the same `seed` and `salt`. */
export function scatter(seed: number, salt: number): number {
  const value: number = Math.sin(seed * 127.1 + salt * 311.7 + 1) * 43_758.545_3;
  return value - Math.floor(value);
}

function between([least, most]: Range, part: number): number {
  return least + (most - least) * part;
}

/** `value` brought back between `-margin` and `length + margin`. */
export function wrap(value: number, length: number, margin: number): number {
  const span: number = length + margin * 2;
  return ((((value + margin) % span) + span) % span) - margin;
}

export function particleCount(layer: Drift, { width, height }: Size): number {
  return Math.min(Math.round((layer.count * width * height) / 1_000_000), layer.count * 3);
}

/** Where the particle `index` of a layer is after `seconds`. Smaller ones are slower: farther. */
export function driftAt(layer: Drift, index: number, seconds: number, area: Size): Placed {
  const depth: number = scatter(index, 1);
  const size: number = between(layer.size, depth);
  const margin: number = size + layer.sway;
  const phase: number = scatter(index, 2) * TURN;
  const swing: number = Math.sin((seconds * layer.swings * TURN) / MINUTE + phase);
  const right: number = between(layer.right, scatter(index, 3));
  const down: number = between(layer.down, depth * 0.7 + scatter(index, 4) * 0.3);
  const turned: number = (seconds * layer.spin * TURN) / MINUTE;
  return {
    x: wrap(
      ((index * SPIRAL) % 1) * area.width + right * seconds + swing * layer.sway,
      area.width,
      margin,
    ),
    y: wrap(scatter(index, 5) * area.height + down * seconds, area.height, margin),
    size,
    angle: layer.spin === 0 ? 0 : phase + (index % 2 === 0 ? turned : -turned),
    alpha: between(layer.alpha, depth) * (1 - layer.twinkle * (0.5 + swing / 2)),
    pick: index,
  };
}

/** Every spark of the shell `index` after `seconds`; none between two shells. */
export function burstAt(layer: Bursts, index: number, seconds: number, area: Size): Placed[] {
  const time: number = seconds / layer.period + index / layer.shells;
  const round: number = Math.floor(time);
  const part: number = (time - round) / BURST_PART;
  if (part >= 1) return [];
  const seed: number = round * layer.shells + index;
  const reach: number = between(layer.radius, scatter(seed, 1)) * (1 - (1 - part) ** 3);
  const fall: number = GRAVITY * (part * layer.period * BURST_PART) ** 2 * 0.5;
  return Array.from({ length: layer.sparks }, (_: unknown, spark: number): Placed => {
    const angle: number = spark * SPIRAL * TURN;
    const distance: number = reach * (0.35 + 0.65 * scatter(spark, seed));
    return {
      x: (0.1 + scatter(seed, 2) * 0.8) * area.width + Math.cos(angle) * distance,
      y: (0.1 + scatter(seed, 3) * 0.8) * area.height * SKY + Math.sin(angle) * distance + fall,
      size: SPARK_SIZE * (1 - part * 0.5),
      angle,
      alpha: (1 - part) ** 1.4,
      pick: seed,
    };
  });
}
