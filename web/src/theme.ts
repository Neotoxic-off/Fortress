export const THEMES: readonly ["graphite", "rose", "midnight", "sage"] = [
  "graphite",
  "rose",
  "midnight",
  "sage",
];

export type ThemeName = (typeof THEMES)[number];

export const DEFAULT_THEME: ThemeName = "graphite";

export const THEME_LABELS: Readonly<Record<ThemeName, string>> = {
  graphite: "Graphite",
  rose: "Rose",
  midnight: "Midnight",
  sage: "Sage",
};

/**
 * Graphite lives in :root; the others override it through [data-theme] in web/css/tokens.css.
 * The server puts the saved theme on <html>, so the page starts in it.
 */
export function applyTheme(name: ThemeName): void {
  document.documentElement.dataset["theme"] = name;
}

/** A still background marks <html> with data-still-background, which web/css/art.css reads. */
export function applyBackgroundMotion(
  animated: boolean,
  root: Pick<Element, "toggleAttribute"> = document.documentElement,
): void {
  root.toggleAttribute("data-still-background", !animated);
}
