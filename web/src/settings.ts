import { DevicesPanel } from "./devicespanel.js";
import type { PairingDialog } from "./pairing.js";
import { element, required } from "./dom.js";
import { installExplorerSetting } from "./explorer.js";
import { AUTO_LOCK_MINUTES, type AutoLockMinutes } from "./idle.js";
import { isPaneShown, leavePane, showPane } from "./panes.js";
import { showDetail } from "./phone.js";
import { preferences, updatePreferences } from "./preferences.js";
import type { Preferences } from "./schema.js";
import { parseSection, sectionForKey, type SettingsSection } from "./sections.js";
import { SecuritySettings } from "./security.js";
import {
  applyTheme,
  EVERYDAY_THEMES,
  SEASON_THEMES,
  THEME_LABELS,
  themeSwatch,
  type ThemeName,
} from "./theme.js";
import {
  type Look,
  LOOK_KEYS,
  LOOK_LABELS,
  type LookKey,
  DEFAULT_LOOK,
  lookChoices,
} from "./look.js";
import { reportError } from "./toast.js";

const LOOK_TITLES: Readonly<Record<LookKey, string>> = {
  scene: "Background",
  accent: "Color",
  shape: "Corners",
  icons: "Icons",
  folders: "Folders",
  typeface: "Type",
  density: "Spacing",
};

/** Shows the saved look in the page; set by the page, which holds what draws the background. */
let showLook: () => void = () => undefined;

export function onLookChange(show: () => void): void {
  showLook = show;
}

/** The Settings page, in place of the files: a menu of sections; every change is saved at once. */
export class SettingsPage {
  public readonly security: SecuritySettings = new SecuritySettings();
  public readonly devices: DevicesPanel;
  private readonly opener: HTMLButtonElement = required("settings-button", HTMLButtonElement);
  private readonly devicesOpener: HTMLButtonElement = required("devices-button", HTMLButtonElement);
  private openedBy: HTMLButtonElement = this.opener;
  private readonly tabs: ReadonlyMap<SettingsSection, HTMLButtonElement> = sectionTabs();
  private readonly refreshExplorer: () => Promise<void> = installExplorerSetting();
  private section: SettingsSection = "appearance";

  public constructor(pairing: PairingDialog) {
    this.devices = new DevicesPanel(pairing);
    installPreferenceControls();
    for (const opener of [this.opener, this.devicesOpener]) {
      opener.addEventListener("click", () => {
        this.openedBy = opener;
        if (opener === this.devicesOpener) this.select("devices");
        showDetail("settings-view", opener === this.devicesOpener);
        this.open();
      });
    }
    required("settings-lock", HTMLButtonElement).addEventListener("click", () => {
      required("lock-button", HTMLButtonElement).click();
    });
    required("settings-back", HTMLButtonElement).addEventListener("click", () => {
      this.close();
    });
    required("settings-up", HTMLButtonElement).addEventListener("click", () => {
      showDetail("settings-view", false);
    });
    this.installMenu();
  }

  public get isOpen(): boolean {
    return isPaneShown("settings");
  }

  /** Escape goes back to the files; every other key stays with the page's own controls. */
  public handleKey(event: KeyboardEvent): void {
    if (event.key !== "Escape") return;
    event.preventDefault();
    this.close();
  }

  private open(): void {
    showPreferences(preferences());
    void this.security.refresh().catch(reportError);
    void this.refreshExplorer().catch(reportError);
    if (this.section === "devices") void this.devices.refresh().catch(reportError);
    showPane("settings");
    this.tabs.get(this.section)?.focus();
  }

  private close(): void {
    leavePane("settings");
    this.openedBy.focus();
  }

  /** A vertical tab list: click a section, or move with the arrow keys, Home and End. */
  private installMenu(): void {
    for (const [section, tab] of this.tabs) {
      tab.addEventListener("click", () => {
        this.select(section);
        showDetail("settings-view", true);
      });
      tab.addEventListener("keydown", (event: KeyboardEvent) => {
        const next: SettingsSection | null = sectionForKey(this.section, event.key);
        if (next === null) return;
        event.preventDefault();
        this.select(next);
        this.tabs.get(next)?.focus();
      });
    }
  }

  private select(section: SettingsSection): void {
    this.section = section;
    if (section === "devices") void this.devices.refresh().catch(reportError);
    for (const [name, tab] of this.tabs) {
      const selected: boolean = name === section;
      tab.setAttribute("aria-selected", String(selected));
      tab.tabIndex = selected ? 0 : -1;
      required(`settings-${name}`, HTMLElement).hidden = !selected;
    }
  }
}

/** Applies a theme and saves it, from Settings or the command palette. */
export function chooseTheme(name: ThemeName): void {
  applyTheme(name);
  check("theme", name);
  save({ theme: name });
}

function chooseLook(change: Partial<Look>): void {
  save({ look: { ...preferences().look, ...change } });
}

function sectionTabs(): Map<SettingsSection, HTMLButtonElement> {
  const tabs: Map<SettingsSection, HTMLButtonElement> = new Map<
    SettingsSection,
    HTMLButtonElement
  >();
  const menu: HTMLElement = required("settings-tabs", HTMLElement);
  for (const tab of menu.querySelectorAll<HTMLButtonElement>("[role=tab]")) {
    const section: SettingsSection | null = parseSection(tab.dataset["section"]);
    if (section === null) throw new Error(`The Settings tab #${tab.id} names no known section.`);
    tabs.set(section, tab);
  }
  return tabs;
}

function installPreferenceControls(): void {
  const capture: HTMLInputElement = required("capture-protection", HTMLInputElement);
  const autoLock: HTMLSelectElement = required("auto-lock", HTMLSelectElement);
  const checkUpdates: HTMLInputElement = required("check-updates", HTMLInputElement);
  const animated: HTMLInputElement = required("animated-background", HTMLInputElement);
  required("theme-options", HTMLElement).replaceChildren(
    ...themeGroup("Every day", EVERYDAY_THEMES),
    ...themeGroup("Seasons and holidays", SEASON_THEMES),
  );
  required("look-options", HTMLElement).replaceChildren(...LOOK_KEYS.map(lookRow));
  required("look-reset", HTMLButtonElement).addEventListener("click", () => {
    chooseLook(DEFAULT_LOOK);
    checkLook(DEFAULT_LOOK);
  });
  capture.addEventListener("change", () => {
    save({ contentProtection: capture.checked });
  });
  checkUpdates.addEventListener("change", () => {
    save({ checkUpdates: checkUpdates.checked });
  });
  animated.addEventListener("change", () => {
    save({ animatedBackground: animated.checked });
  });
  autoLock.addEventListener("change", () => {
    const minutes: AutoLockMinutes | undefined = AUTO_LOCK_MINUTES.find(
      (choice: AutoLockMinutes) => String(choice) === autoLock.value,
    );
    if (minutes !== undefined) save({ autoLockMinutes: minutes });
  });
}

function showPreferences(current: Preferences): void {
  check("theme", current.theme);
  checkLook(current.look);
  required("capture-protection", HTMLInputElement).checked = current.contentProtection;
  required("auto-lock", HTMLSelectElement).value = String(current.autoLockMinutes);
  required("check-updates", HTMLInputElement).checked = current.checkUpdates;
  required("animated-background", HTMLInputElement).checked = current.animatedBackground;
}

function save(change: Partial<Preferences>): void {
  const saving: Promise<void> = updatePreferences(change);
  void saving.then(showLook).catch(reportError);
}

function themeGroup(title: string, names: readonly ThemeName[]): readonly HTMLElement[] {
  const options: HTMLDivElement = element("div", "theme-options");
  options.append(
    ...names.map((name: ThemeName) =>
      choice("theme", name, "theme-option", [themeSwatch(name), THEME_LABELS[name]], () => {
        chooseTheme(name);
      }),
    ),
  );
  return [element("p", "theme-group", title), options];
}

/** One question of Your Look, with its answers side by side. */
function lookRow(key: LookKey): HTMLElement {
  const title: HTMLParagraphElement = element("p", "settings-row-title", LOOK_TITLES[key]);
  title.id = `look-${key}-title`;
  const options: HTMLDivElement = element("div", `look-options look-${key}`);
  options.setAttribute("role", "radiogroup");
  options.setAttribute("aria-labelledby", title.id);
  options.append(...lookOptions(key));
  const row: HTMLDivElement = element("div", "settings-row settings-row-stacked look-row");
  row.append(title, options);
  return row;
}

function lookOptions(key: LookKey): HTMLLabelElement[] {
  const labels: Readonly<Record<string, string>> = LOOK_LABELS[key];
  return lookChoices(key).map((value: Look[LookKey]) => {
    const option: HTMLLabelElement = choice(
      key,
      value,
      "look-option",
      [labels[value] ?? ""],
      () => {
        chooseLook({ [key]: value });
      },
    );
    option.dataset["choice"] = value;
    return option;
  });
}

function choice(
  name: string,
  value: string,
  className: string,
  content: readonly (Node | string)[],
  choose: () => void,
): HTMLLabelElement {
  const option: HTMLLabelElement = element("label", className);
  const input: HTMLInputElement = element("input", "visually-hidden");
  input.type = "radio";
  input.name = name;
  input.value = value;
  input.addEventListener("change", choose);
  option.append(input, ...content);
  return option;
}

function checkLook(look: Look): void {
  for (const key of LOOK_KEYS) check(key, look[key]);
}

function check(name: string, value: string): void {
  const page: HTMLElement = required("settings-appearance", HTMLElement);
  for (const input of page.querySelectorAll<HTMLInputElement>(`input[name="${name}"]`)) {
    input.checked = input.value === value;
  }
}
