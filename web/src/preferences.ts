import { fetchPreferences, savePreferences } from "./api.js";
import { DEFAULT_AUTO_LOCK_MINUTES } from "./idle.js";
import { DEFAULT_LOOK } from "./look.js";
import type { Preferences } from "./schema.js";
import { DEFAULT_SORT } from "./sort.js";
import { DEFAULT_THEME } from "./theme.js";

export const DEFAULT_PREFERENCES: Preferences = {
  theme: DEFAULT_THEME,
  viewMode: "grid",
  contentProtection: true,
  autoLockMinutes: DEFAULT_AUTO_LOCK_MINUTES,
  sort: DEFAULT_SORT,
  checkUpdates: true,
  animatedBackground: true,
  look: DEFAULT_LOOK,
  importExplained: false,
};

let current: Preferences = DEFAULT_PREFERENCES;
let loaded: boolean = false;
let saving: Promise<void> = Promise.resolve();

/** The preferences as last loaded or changed. */
export function preferences(): Preferences {
  return current;
}

export async function loadPreferences(): Promise<Preferences> {
  current = await fetchPreferences();
  loaded = true;
  return current;
}

/**
 * Saves run one after another, so the server ends with the last change. Until a load has
 * succeeded a change loads first: saving on top of the defaults would overwrite the saved set.
 */
export async function updatePreferences(change: Partial<Preferences>): Promise<void> {
  const queued: Promise<void> = saving
    .catch(() => undefined)
    .then(async () => {
      if (!loaded) await loadPreferences();
      current = { ...current, ...change };
      await savePreferences(current);
    });
  saving = queued;
  await queued;
}
