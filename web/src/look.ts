/** What people change over a theme: its color, shapes, icons, folders, type, spacing and scene. */

import { SCENE_LABELS, type SceneChoice } from "./scenes.js";

export type Accent =
  "theme" | "blue" | "purple" | "pink" | "red" | "orange" | "yellow" | "green" | "teal";
export type Shape = "theme" | "square" | "soft" | "round";
export type IconStyle = "theme" | "thin" | "regular" | "bold" | "duotone";
export type FolderStyle = "theme" | "flat" | "outline" | "glass";
export type Typeface = "theme" | "system" | "rounded" | "serif" | "mono";
export type Density = "theme" | "compact" | "regular" | "roomy";

export interface Look {
  readonly scene: SceneChoice;
  readonly accent: Accent;
  readonly shape: Shape;
  readonly icons: IconStyle;
  readonly folders: FolderStyle;
  readonly typeface: Typeface;
  readonly density: Density;
}

export type LookKey = keyof Look;

type Labels<Key extends LookKey> = Readonly<Record<Look[Key], string>>;

/** Every choice with its label, "theme" first. core/src/config.rs (Look) holds the same list. */
export const LOOK_LABELS: { readonly [Key in LookKey]: Labels<Key> } = {
  scene: SCENE_LABELS,
  accent: {
    theme: "From the theme",
    blue: "Blue",
    purple: "Purple",
    pink: "Pink",
    red: "Red",
    orange: "Orange",
    yellow: "Yellow",
    green: "Green",
    teal: "Teal",
  },
  shape: { theme: "From the theme", square: "Square", soft: "Soft", round: "Round" },
  icons: {
    theme: "From the theme",
    thin: "Thin",
    regular: "Regular",
    bold: "Bold",
    duotone: "Two tones",
  },
  folders: { theme: "Classic", flat: "Flat", outline: "Outline", glass: "Glass" },
  typeface: {
    theme: "From the theme",
    system: "System",
    rounded: "Rounded",
    serif: "Serif",
    mono: "Typewriter",
  },
  density: { theme: "From the theme", compact: "Compact", regular: "Regular", roomy: "Roomy" },
};

export const LOOK_KEYS: readonly LookKey[] = [
  "scene",
  "accent",
  "shape",
  "icons",
  "folders",
  "typeface",
  "density",
];

/** The theme as it is. */
export const DEFAULT_LOOK: Look = {
  scene: "theme",
  accent: "theme",
  shape: "theme",
  icons: "theme",
  folders: "theme",
  typeface: "theme",
  density: "theme",
};

export function lookChoices<Key extends LookKey>(key: Key): readonly Look[Key][] {
  // The keys of a record that lists every choice are those choices.
  return Object.keys(LOOK_LABELS[key]) as Look[Key][];
}

/** Each choice but the scene is a [data-look-…] block of web/css/look.css. */
export function applyLook(
  look: Look,
  root: Pick<HTMLElement, "dataset"> = document.documentElement,
): void {
  for (const key of LOOK_KEYS) {
    root.dataset[`look${key.charAt(0).toUpperCase()}${key.slice(1)}`] = look[key];
  }
}
