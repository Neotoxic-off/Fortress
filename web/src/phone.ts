import { required } from "./dom.js";

/**
 * What differs on a phone: tabs under the thumb, one page at a time, gestures in place of the
 * mouse, and messages to the Android app (android/app, PageMessages.java).
 */

/** Set by the server on the page of the Android app (src/server.rs). */
const ANDROID: string = "android";
const DRAWER_ATTRIBUTE: string = "data-drawer";
const DETAIL_ATTRIBUTE: string = "data-detail";
/** A swipe is at least this long, in pixels, and this many times longer than it is high. */
const SWIPE_PIXELS: number = 60;
const SWIPE_SLOPE: number = 2;

const TABS: readonly ["files", "photos", "passwords", "browse"] = [
  "files",
  "photos",
  "passwords",
  "browse",
];
export type Tab = (typeof TABS)[number];

export interface TabState {
  /** The sidebar, or Settings, which is opened from it. */
  readonly browsing: boolean;
  readonly passwordsShown: boolean;
  readonly photosShown: boolean;
}

export interface Point {
  readonly x: number;
  readonly y: number;
}

/** What the tabs open. */
export interface TabTargets {
  readonly files: () => void;
  readonly photos: () => void;
  readonly passwords: () => void;
}

/** What the app does for the page: the names PageMessages.java knows. */
export type AppMessage = "awake" | "ground" | "releases" | "picked" | "exported";

export function onPhone(): boolean {
  return document.documentElement.dataset["platform"] === ANDROID;
}

/** Tells the Android app; the window of Windows has nothing to do with these. */
export function tellApp(message: AppMessage, value: string): void {
  if (onPhone()) window.ipc?.postMessage(`${message}:${value}`);
}

/** The tab that stands for what is on screen. */
export function currentTab(state: TabState): Tab {
  if (state.browsing) return "browse";
  if (state.passwordsShown) return "passwords";
  return state.photosShown ? "photos" : "files";
}

/** 1 for the next file, -1 for the previous one, 0 when the finger did something else. */
export function swipeStep(from: Point, to: Point): -1 | 0 | 1 {
  const across: number = to.x - from.x;
  const down: number = to.y - from.y;
  if (Math.abs(across) < SWIPE_PIXELS || Math.abs(across) < SWIPE_SLOPE * Math.abs(down)) return 0;
  return across < 0 ? 1 : -1;
}

/** Runs `steps` until one had something to close; false when none had. */
export function firstToClose(steps: readonly (() => boolean)[]): boolean {
  return steps.some((step: () => boolean) => step());
}

/** Keeps the screen on while at least one kind of work runs: a screen that turns off locks. */
export class AwakeKeeper {
  private readonly running: Set<string> = new Set<string>();
  private readonly tell: (on: boolean) => void;

  public constructor(tell: (on: boolean) => void) {
    this.tell = tell;
  }

  public set(work: string, on: boolean): void {
    const before: boolean = this.running.size > 0;
    if (on) this.running.add(work);
    else this.running.delete(work);
    const after: boolean = this.running.size > 0;
    if (after !== before) this.tell(after);
  }
}

const awake: AwakeKeeper = new AwakeKeeper((on: boolean): void => {
  tellApp("awake", on ? "on" : "off");
});

export function keepAwake(work: string, on: boolean): void {
  awake.set(work, on);
}

/** "#rrggbb" for "rgb(r, g, b)", as the app reads colors; null for one that lets others through. */
export function hexColor(computed: string): string | null {
  const parts: string[] = /^rgb\((\d+), (\d+), (\d+)\)$/u.exec(computed)?.slice(1) ?? [];
  if (parts.length === 0) return null;
  return `#${parts.map((part: string) => Number(part).toString(16).padStart(2, "0")).join("")}`;
}

/** The bars of Android take the color of the page. */
export function showGround(): void {
  const color: string | null = hexColor(getComputedStyle(document.body).backgroundColor);
  if (color !== null) tellApp("ground", color);
}

/** Texts and controls that only make sense on one kind of device (`data-phone` in index.html). */
export function useWordsOfPhone(): void {
  if (!onPhone()) return;
  for (const place of document.querySelectorAll<HTMLElement>("[data-phone]")) {
    const words: string = place.dataset["phone"] ?? "";
    if (place instanceof HTMLInputElement) place.placeholder = words;
    else place.replaceChildren(...[...place.children].filter(isPicture), words);
  }
}

function isPicture(child: Element): boolean {
  return child instanceof SVGElement;
}

/** Opens the detail of a page whose list fills a phone: a section of Settings, a login. */
export function showDetail(page: "settings-view" | "passwords-view", on: boolean): void {
  required(page, HTMLElement).toggleAttribute(DETAIL_ATTRIBUTE, on);
}

/** The bar of tabs, and the sidebar as the page behind Browse. */
export class PhoneTabs {
  private readonly bar: HTMLElement = required("tabbar", HTMLElement);
  private readonly sidebar: HTMLElement = required("sidebar", HTMLElement);
  private readonly targets: TabTargets;

  public constructor(targets: TabTargets) {
    this.targets = targets;
  }

  public install(): void {
    for (const tab of TABS) {
      this.button(tab).addEventListener("click", () => {
        this.choose(tab);
      });
    }
    this.sidebar.addEventListener("click", (event: MouseEvent) => {
      if (event.target instanceof Element && event.target.closest(".nav-row") !== null) {
        this.setDrawer(false);
      }
    });
    // The sidebar already marks what is on screen, whatever opened it.
    new MutationObserver(() => {
      this.show();
    }).observe(this.sidebar, {
      subtree: true,
      childList: true,
      attributeFilter: ["aria-current", "hidden"],
    });
    this.show();
  }

  /** True when the sidebar was open. */
  public closeDrawer(): boolean {
    const open: boolean = this.isDrawerOpen;
    this.setDrawer(false);
    return open;
  }

  private get isDrawerOpen(): boolean {
    return document.documentElement.hasAttribute(DRAWER_ATTRIBUTE);
  }

  private choose(tab: Tab): void {
    if (tab === "browse") {
      this.setDrawer(!this.isDrawerOpen);
      return;
    }
    this.setDrawer(false);
    this.targets[tab]();
  }

  private setDrawer(open: boolean): void {
    document.documentElement.toggleAttribute(DRAWER_ATTRIBUTE, open);
    this.show();
  }

  private show(): void {
    const current: Tab = currentTab({
      browsing: this.isDrawerOpen || this.sidebar.hasAttribute("hidden"),
      passwordsShown: this.isMarked("#passwords-button[aria-current='true']"),
      photosShown: this.isMarked("#library-nav [data-location='photos'][aria-current]"),
    });
    for (const tab of TABS) this.button(tab).setAttribute("aria-current", String(tab === current));
  }

  private isMarked(selector: string): boolean {
    return this.sidebar.querySelector(selector) !== null;
  }

  private button(tab: Tab): HTMLButtonElement {
    const found: HTMLButtonElement | null = this.bar.querySelector<HTMLButtonElement>(
      `[data-tab="${tab}"]`,
    );
    if (found === null) throw new Error(`The tab bar has no ${tab} tab.`);
    return found;
  }
}

/** The dialog on top answers as to Escape: one that must not be left stays. */
export function closeTopDialog(): boolean {
  const open: readonly HTMLDialogElement[] = [
    ...document.querySelectorAll<HTMLDialogElement>("dialog[open]"),
  ];
  const focused: HTMLDialogElement | undefined = open.find((dialog: HTMLDialogElement) =>
    dialog.contains(document.activeElement),
  );
  const top: HTMLDialogElement | undefined = focused ?? open.at(-1);
  if (top === undefined) return false;
  if (top.dispatchEvent(new Event("cancel", { cancelable: true }))) top.close();
  return true;
}

/** Presses the Back button of the step of the setup that is on screen. */
export function pressBackOfStep(): boolean {
  const buttons: readonly HTMLButtonElement[] = [
    ...document.querySelectorAll<HTMLButtonElement>(
      ":is(#onboarding, #lock) button[id$='-back']:not([hidden])",
    ),
  ];
  const back: HTMLButtonElement | undefined = buttons.find(
    (button: HTMLButtonElement) => button.offsetParent !== null,
  );
  back?.click();
  return back !== undefined;
}
