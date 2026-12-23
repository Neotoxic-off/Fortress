import { element, required } from "./dom.js";
import { installExplorerSetting } from "./explorer.js";
import { AUTO_LOCK_MINUTES, type AutoLockMinutes } from "./idle.js";
import { preferences, updatePreferences } from "./preferences.js";
import type { Preferences } from "./schema.js";
import { SecuritySettings } from "./security.js";
import { applyTheme, THEME_LABELS, THEMES, type ThemeName } from "./theme.js";
import { reportError } from "./toast.js";

/** Wires the Settings button and dialog: every change applies and is saved at once. */
export function installSettings(): SecuritySettings {
  const dialog: HTMLDialogElement = required("settings-dialog", HTMLDialogElement);
  const options: HTMLElement = required("theme-options", HTMLElement);
  const capture: HTMLInputElement = required("capture-protection", HTMLInputElement);
  const autoLock: HTMLSelectElement = required("auto-lock", HTMLSelectElement);
  const checkUpdates: HTMLInputElement = required("check-updates", HTMLInputElement);
  const security: SecuritySettings = new SecuritySettings();
  const refreshExplorer: () => Promise<void> = installExplorerSetting();
  options.replaceChildren(...THEMES.map(themeOption));
  capture.addEventListener("change", () => {
    save({ contentProtection: capture.checked });
  });
  checkUpdates.addEventListener("change", () => {
    save({ checkUpdates: checkUpdates.checked });
  });
  autoLock.addEventListener("change", () => {
    const minutes: 1 | 5 | 15 | 30 | undefined = AUTO_LOCK_MINUTES.find(
      (choice: AutoLockMinutes) => String(choice) === autoLock.value,
    );
    if (minutes !== undefined) save({ autoLockMinutes: minutes });
  });
  required("settings-button", HTMLButtonElement).addEventListener("click", () => {
    const current: Preferences = preferences();
    checkTheme(options, current.theme);
    capture.checked = current.contentProtection;
    autoLock.value = String(current.autoLockMinutes);
    checkUpdates.checked = current.checkUpdates;
    void security.refresh().catch(reportError);
    void refreshExplorer().catch(reportError);
    dialog.showModal();
  });
  required("settings-done", HTMLButtonElement).addEventListener("click", () => {
    dialog.close();
  });
  return security;
}

/** Applies a theme and saves it, from Settings or the command palette. */
export function chooseTheme(name: ThemeName): void {
  applyTheme(name);
  save({ theme: name });
}

function save(change: Partial<Preferences>): void {
  void updatePreferences(change).catch(reportError);
}

function themeOption(name: ThemeName): HTMLLabelElement {
  const option: HTMLLabelElement = element("label", "theme-option");
  const input: HTMLInputElement = element("input");
  input.type = "radio";
  input.name = "theme";
  input.value = name;
  input.className = "visually-hidden";
  input.addEventListener("change", () => {
    chooseTheme(name);
  });
  option.append(input, element("span", `theme-swatch theme-swatch-${name}`), THEME_LABELS[name]);
  return option;
}

function checkTheme(options: HTMLElement, name: ThemeName): void {
  for (const input of options.querySelectorAll("input")) input.checked = input.value === name;
}
