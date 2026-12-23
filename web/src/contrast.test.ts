import { describe, expect, it } from "vitest";

import tokensCss from "../css/tokens.css?raw";

/** WCAG 2.2 minimum for body text (1.4.3, level AA). */
const BODY_TEXT_RATIO: number = 4.5;
const THEMES: readonly string[] = ["graphite", "rose", "midnight", "sage"];
const TEXT_TOKENS: readonly string[] = [
  "color-text",
  "color-secondary",
  "color-tertiary",
  "color-muted",
];
const DECLARATION: RegExp = /--([\w-]+):\s*([^;]+);/gu;
const RGBA: RegExp = /^rgba\((\d+),\s*(\d+),\s*(\d+),\s*([\d.]+)\)$/u;
const HEX: RegExp = /^#([\da-f]{2})([\da-f]{2})([\da-f]{2})$/iu;

type Rgb = readonly [number, number, number];

/** The custom properties declared in the block that starts with `selector {`. */
function block(selector: string): ReadonlyMap<string, string> {
  const start: number = tokensCss.indexOf(`${selector} {`);
  const body: string = tokensCss.slice(start, tokensCss.indexOf("\n}", start));
  return new Map(
    Array.from(body.matchAll(DECLARATION), (match: RegExpExecArray): [string, string] => [
      match[1] ?? "",
      (match[2] ?? "").trim(),
    ]),
  );
}

/** Graphite is the bare `:root`; another theme overrides some of its tokens. */
function tokens(theme: string): ReadonlyMap<string, string> {
  const base: ReadonlyMap<string, string> = block(":root");
  if (theme === "graphite") return base;
  return new Map([...base, ...block(`:root[data-theme="${theme}"]`)]);
}

function token(theme: string, name: string): string {
  const value: string | undefined = tokens(theme).get(name);
  if (value === undefined) throw new Error(`--${name} is missing from the ${theme} theme`);
  return value;
}

function hex(value: string): Rgb {
  const match: RegExpExecArray | null = HEX.exec(value);
  if (match === null) throw new Error(`${value} is not a #rrggbb color`);
  const channel = (group: number): number => parseInt(match[group] ?? "", 16);
  return [channel(1), channel(2), channel(3)];
}

/** A translucent surface as it shows over `under`. */
function over(value: string, under: Rgb): Rgb {
  const match: RegExpExecArray | null = RGBA.exec(value);
  if (match === null) return hex(value);
  const alpha: number = Number(match[4]);
  const mix = (group: number, below: number): number =>
    Math.round(Number(match[group]) * alpha + below * (1 - alpha));
  const [red, green, blue]: Rgb = under;
  return [mix(1, red), mix(2, green), mix(3, blue)];
}

function luminance(color: Rgb): number {
  const [red, green, blue]: number[] = color.map((channel: number) => {
    const ratio: number = channel / 255;
    return ratio <= 0.03928 ? ratio / 12.92 : ((ratio + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * (red ?? 0) + 0.7152 * (green ?? 0) + 0.0722 * (blue ?? 0);
}

function contrast(first: Rgb, second: Rgb): number {
  const [light, dark]: number[] = [luminance(first), luminance(second)].sort(
    (a: number, b: number) => b - a,
  );
  return ((light ?? 0) + 0.05) / ((dark ?? 0) + 0.05);
}

/** The window, the sheets and the dialogs (glass over the wallpaper's base color). */
function backgrounds(theme: string): Readonly<Record<string, Rgb>> {
  const base: Rgb = hex(token(theme, "color-base"));
  return {
    base,
    sheet: hex(token(theme, "color-sheet")),
    window: over(token(theme, "glass-window"), base),
    dialog: over(token(theme, "glass-raised"), base),
  };
}

const CASES: [string, string, string][] = THEMES.flatMap((theme: string) =>
  TEXT_TOKENS.flatMap((text: string) =>
    Object.keys(backgrounds(theme)).map((surface: string): [string, string, string] => [
      theme,
      text,
      surface,
    ]),
  ),
);

describe("theme text contrast", () => {
  it.each(CASES)(
    "%s --%s on the %s reaches 4.5:1",
    (theme: string, text: string, surface: string): void => {
      const background: Rgb | undefined = backgrounds(theme)[surface];

      const ratio: number = contrast(hex(token(theme, text)), background ?? [0, 0, 0]);

      expect(ratio).toBeGreaterThanOrEqual(BODY_TEXT_RATIO);
    },
  );

  it("title bar text reaches 4.5:1 on the title bar", () => {
    const ratio: number = contrast(
      hex(token("graphite", "titlebar-text")),
      hex(token("graphite", "titlebar")),
    );

    expect(ratio).toBeGreaterThanOrEqual(BODY_TEXT_RATIO);
  });

  it("measures black on white as 21:1", () => {
    expect(contrast([0, 0, 0], [255, 255, 255])).toBeCloseTo(21, 5);
  });
});
