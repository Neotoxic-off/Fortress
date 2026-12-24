/** The sections of the Settings page, in the order its menu lists them. */
export const SETTINGS_SECTIONS: readonly [
  "appearance",
  "privacy",
  "explorer",
  "security",
  "vault",
  "devices",
  "updates",
  "about",
] = ["appearance", "privacy", "explorer", "security", "vault", "devices", "updates", "about"];

export type SettingsSection = (typeof SETTINGS_SECTIONS)[number];

/** The section a `data-section` value names, or null for any other value. */
export function parseSection(value: string | undefined): SettingsSection | null {
  return SETTINGS_SECTIONS.find((section: SettingsSection) => section === value) ?? null;
}

/**
 * Where a key moves in the vertical section menu: up and down wrap around, Home and End go to the
 * ends; null for a key the menu does not handle.
 */
export function sectionForKey(current: SettingsSection, key: string): SettingsSection | null {
  const last: number = SETTINGS_SECTIONS.length - 1;
  const index: number = SETTINGS_SECTIONS.indexOf(current);
  const target: Readonly<Record<string, number>> = {
    ArrowDown: index === last ? 0 : index + 1,
    ArrowUp: index === 0 ? last : index - 1,
    Home: 0,
    End: last,
  };
  const position: number | undefined = target[key];
  return position === undefined ? null : (SETTINGS_SECTIONS[position] ?? null);
}
