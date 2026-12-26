import { describe, expect, it } from "vitest";

import lookCss from "../css/look.css?raw";
import themesCss from "../css/themes.css?raw";
import tokensCss from "../css/tokens.css?raw";
import { lookChoices } from "./look.js";
import { THEMES, type ThemeName } from "./theme.js";

/** WCAG 2.2 minimum for body text (1.4.3, level AA). */
const BODY_TEXT_RATIO: number = 4.5;
const TEXT_TOKENS: readonly string[] = [
  "color-text",
  "color-secondary",
  "color-tertiary",
  "color-muted",
  "color-accent",
  "color-danger",
];
const SURFACE_TOKENS: readonly string[] = [
  "color-base",
  "surface-window",
  "color-sheet",
  "surface-raised",
];
/** What every theme says for itself: a token left out would come from Graphite. */
const OWN_TOKENS: readonly string[] = [
  ...TEXT_TOKENS,
  ...SURFACE_TOKENS,
  "color-accent-ink",
  "folder-back",
  "folder-front",
];
const ACCENT: RegExp =
  /data-look-accent="(\w+)"\] \{\s*--color-accent: light-dark\((#\w{6}), (#\w{6})\);/gu;
/** The ink on a chosen accent, on a light theme and on a dark one. */
const ACCENT_INK: RegExp = /--color-accent-ink: light-dark\((#\w{6}), (#\w{6})\);/u;
const DECLARATION: RegExp = /--([\w-]+):\s*([^;]+);/gu;
const HEX: RegExp = /^#([\da-f]{2})([\da-f]{2})([\da-f]{2})$/iu;

type Rgb = readonly [number, number, number];

/** The custom properties a theme declares in web/css/themes.css. */
function tokens(theme: ThemeName): ReadonlyMap<string, string> {
  const start: number = themesCss.indexOf(`[data-theme="${theme}"] {`);
  const body: string = start < 0 ? "" : themesCss.slice(start, themesCss.indexOf("\n}", start));
  return new Map(
    Array.from(body.matchAll(DECLARATION), (match: RegExpExecArray): [string, string] => [
      match[1] ?? "",
      (match[2] ?? "").trim(),
    ]),
  );
}

function isLightTheme(theme: ThemeName): boolean {
  const start: number = themesCss.indexOf(`[data-theme="${theme}"] {`);
  return themesCss.slice(start, start + 80).includes("color-scheme: light");
}

function token(theme: ThemeName, name: string): Rgb {
  const value: string | undefined = tokens(theme).get(name);
  if (value === undefined) throw new Error(`--${name} is missing from the ${theme} theme`);
  return hex(value);
}

function hex(value: string): Rgb {
  const match: RegExpExecArray | null = HEX.exec(value);
  if (match === null) throw new Error(`${value} is not a #rrggbb color`);
  const channel = (group: number): number => parseInt(match[group] ?? "", 16);
  return [channel(1), channel(2), channel(3)];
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

const CASES: [ThemeName, string, string][] = THEMES.flatMap((theme: ThemeName) =>
  TEXT_TOKENS.flatMap((text: string) =>
    SURFACE_TOKENS.map((surface: string): [ThemeName, string, string] => [theme, text, surface]),
  ),
);

describe("theme contrast", () => {
  it.each(CASES)(
    "%s --%s on --%s reaches 4.5:1",
    (theme: ThemeName, text: string, surface: string): void => {
      const ratio: number = contrast(token(theme, text), token(theme, surface));

      expect(ratio).toBeGreaterThanOrEqual(BODY_TEXT_RATIO);
    },
  );

  it.each(
    THEMES.flatMap((theme: ThemeName): [ThemeName, string][] => [
      [theme, "color-accent"],
      [theme, "color-danger"],
    ]),
  )("%s writes on its --%s buttons at 4.5:1", (theme: ThemeName, fill: string): void => {
    const ratio: number = contrast(token(theme, "color-accent-ink"), token(theme, fill));

    expect(ratio).toBeGreaterThanOrEqual(BODY_TEXT_RATIO);
  });

  it.each(
    Array.from(lookCss.matchAll(ACCENT), (match: RegExpExecArray): [string, Rgb, Rgb] => [
      match[1] ?? "",
      hex(match[2] ?? ""),
      hex(match[3] ?? ""),
    ]),
  )(
    "the %s accent can be read on every theme",
    (_name: string, onLight: Rgb, onDark: Rgb): void => {
      const ink: RegExpExecArray | null = ACCENT_INK.exec(lookCss);
      const ratios: number[] = THEMES.flatMap((theme: ThemeName) => {
        const isLight: boolean = isLightTheme(theme);
        const accent: Rgb = isLight ? onLight : onDark;
        const inkColor: Rgb = hex((isLight ? ink?.[1] : ink?.[2]) ?? "");
        return [
          ...SURFACE_TOKENS.map((surface: string) => contrast(accent, token(theme, surface))),
          contrast(inkColor, accent),
          contrast(inkColor, token(theme, "color-danger")),
        ];
      });

      expect(Math.min(...ratios)).toBeGreaterThanOrEqual(BODY_TEXT_RATIO);
    },
  );

  it("checks every accent people can choose", () => {
    const checked: string[] = Array.from(
      lookCss.matchAll(ACCENT),
      (match: RegExpExecArray) => match[1] ?? "",
    );

    expect(["theme", ...checked]).toEqual(lookChoices("accent"));
  });

  it.each([...THEMES])("%s declares every color of its own", (theme: ThemeName) => {
    const declared: ReadonlyMap<string, string> = tokens(theme);

    expect(OWN_TOKENS.filter((name: string) => !declared.has(name))).toEqual([]);
  });

  it("only uses tokens that exist", () => {
    const used: string[] = Array.from(
      `${tokensCss}${themesCss}`.matchAll(/var\(--([\w-]+)/gu),
      (match: RegExpExecArray) => match[1] ?? "",
    );
    const declared: ReadonlySet<string> = new Set(
      Array.from(
        `${tokensCss}${themesCss}`.matchAll(DECLARATION),
        (match: RegExpExecArray) => match[1] ?? "",
      ),
    );

    expect(used.filter((name: string) => !declared.has(name))).toEqual([]);
  });

  it("measures black on white as 21:1", () => {
    expect(contrast([0, 0, 0], [255, 255, 255])).toBeCloseTo(21, 5);
  });
});
