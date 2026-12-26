import { element } from "./dom.js";

export type ThemeName =
  | "graphite"
  | "ink"
  | "slate"
  | "midnight"
  | "rose"
  | "sage"
  | "forest"
  | "bordeaux"
  | "terminal"
  | "paper"
  | "sepia"
  | "porcelain"
  | "contrast"
  | "christmas"
  | "newyear"
  | "valentine"
  | "blossom"
  | "easter"
  | "summer"
  | "autumn"
  | "halloween"
  | "birthday";

/** The themes for every day, dark ones first. */
export const EVERYDAY_THEMES: readonly ThemeName[] = [
  "graphite",
  "ink",
  "slate",
  "midnight",
  "rose",
  "sage",
  "forest",
  "bordeaux",
  "terminal",
  "paper",
  "sepia",
  "porcelain",
  "contrast",
];

/** The themes of a season or a holiday, as they come in the year. */
export const SEASON_THEMES: readonly ThemeName[] = [
  "newyear",
  "valentine",
  "blossom",
  "easter",
  "summer",
  "birthday",
  "autumn",
  "halloween",
  "christmas",
];

/** Every theme. web/css/themes.css and core/src/config.rs (Theme) hold the same list. */
export const THEMES: readonly ThemeName[] = [...EVERYDAY_THEMES, ...SEASON_THEMES];

export const DEFAULT_THEME: ThemeName = "graphite";

export const THEME_LABELS: Readonly<Record<ThemeName, string>> = {
  graphite: "Graphite",
  ink: "Ink",
  slate: "Slate",
  midnight: "Midnight",
  rose: "Rose",
  sage: "Sage",
  forest: "Forest",
  bordeaux: "Bordeaux",
  terminal: "Terminal",
  paper: "Paper",
  sepia: "Sepia",
  porcelain: "Porcelain",
  contrast: "Contrast",
  christmas: "Christmas",
  newyear: "New Year",
  valentine: "Valentine",
  blossom: "Blossom",
  easter: "Easter",
  summer: "Summer",
  autumn: "Autumn",
  halloween: "Halloween",
  birthday: "Birthday",
};

/**
 * Each theme is a [data-theme] block of web/css/themes.css.
 * The server puts the saved theme on <html>, so the page starts in it.
 */
export function applyTheme(name: ThemeName): void {
  document.documentElement.dataset["theme"] = name;
}

/** A miniature of the theme `name`, which paints itself with that theme's own colors. */
export function themeSwatch(name: ThemeName): HTMLSpanElement {
  const swatch: HTMLSpanElement = element("span", "theme-swatch");
  swatch.dataset["theme"] = name;
  return swatch;
}

/** A still background marks <html> with data-still-background, which web/css/art.css reads. */
export function applyBackgroundMotion(
  animated: boolean,
  root: Pick<Element, "toggleAttribute"> = document.documentElement,
): void {
  root.toggleAttribute("data-still-background", !animated);
}
