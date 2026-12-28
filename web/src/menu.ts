import { button, element, icon, required, type IconName } from "./dom.js";
import type { FolderColor } from "./marks.js";

export interface MenuItem {
  readonly label: string;
  readonly icon: IconName;
  readonly hint?: string;
  readonly run: () => void;
  readonly danger?: true;
  /** Set on a choice among several (a sort order): the menu marks the chosen one. */
  readonly checked?: boolean;
  /** A dot of this color follows the label. */
  readonly color?: FolderColor;
}

const VIEWPORT_MARGIN: number = 8;
const FOCUS_STEPS: Readonly<Record<string, number>> = { ArrowDown: 1, ArrowUp: -1 };

let installed: boolean = false;
let restoreFocus: HTMLElement | null = null;

/** Keeps a menu edge starting at `start` with this `size` inside the viewport. */
export function clampToViewport(start: number, size: number, viewport: number): number {
  return Math.max(VIEWPORT_MARGIN, Math.min(start, viewport - size - VIEWPORT_MARGIN));
}

/** Index of the item focus moves to, wrapping at both ends; -1 when there is none. */
export function nextIndex(current: number, step: number, length: number): number {
  if (length === 0) return -1;
  if (current < 0) return step > 0 ? 0 : length - 1;
  return (current + step + length) % length;
}

/** True for the first destructive item after safe ones, which a separator sets apart. */
export function startsDangerGroup(items: readonly MenuItem[], index: number): boolean {
  return index > 0 && items[index]?.danger === true && items[index - 1]?.danger !== true;
}

/** A button showing the item's icon and label, shared by the menu and the action bar. */
export function itemButton(
  item: MenuItem,
  className: string,
  onClick: () => void,
): HTMLButtonElement {
  const created: HTMLButtonElement = button(
    item.danger === true ? `${className} danger` : className,
    "",
    onClick,
  );
  if (item.hint !== undefined) created.title = item.hint;
  created.append(icon(item.icon), element("span", "", item.label));
  if (item.color !== undefined) {
    const dot: HTMLSpanElement = element("span", "color-dot");
    dot.dataset["color"] = item.color;
    created.append(dot);
  }
  return created;
}

export function installMenu(): void {
  if (installed) return;
  installed = true;
  menuElement().addEventListener("keydown", onMenuKey);
  document.addEventListener("pointerdown", closeUnlessInside, true);
  window.addEventListener("blur", closeMenu);
  window.addEventListener("resize", closeMenu);
}

export function openMenu(items: readonly MenuItem[], x: number, y: number): void {
  closeMenu();
  if (items.length === 0) return;
  const menu: HTMLElement = menuElement();
  restoreFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
  menu.replaceChildren(...menuChildren(items));
  menu.hidden = false;
  // The offset sizes ignore the opening transition, which starts scaled down.
  menu.style.left = `${String(clampToViewport(x, menu.offsetWidth, window.innerWidth))}px`;
  menu.style.top = `${String(clampToViewport(y, menu.offsetHeight, window.innerHeight))}px`;
  menu.querySelector("button")?.focus();
}

/** False when no menu was open. */
export function closeMenu(): boolean {
  const menu: HTMLElement = menuElement();
  if (menu.hidden) return false;
  // Its items stay while it fades out; the next opening replaces them.
  menu.hidden = true;
  if (restoreFocus?.isConnected === true) restoreFocus.focus();
  restoreFocus = null;
  return true;
}

function menuElement(): HTMLElement {
  return required("context-menu", HTMLElement);
}

function menuChildren(items: readonly MenuItem[]): HTMLElement[] {
  return items.flatMap((item: MenuItem, index: number) => {
    const entry: HTMLButtonElement = itemButton(item, "menu-item", () => {
      closeMenu();
      item.run();
    });
    if (item.checked === undefined) {
      entry.setAttribute("role", "menuitem");
    } else {
      entry.setAttribute("role", "menuitemradio");
      entry.setAttribute("aria-checked", String(item.checked));
    }
    return startsDangerGroup(items, index) ? [separator(), entry] : [entry];
  });
}

function separator(): HTMLElement {
  const line: HTMLDivElement = element("div", "menu-separator");
  line.setAttribute("role", "separator");
  return line;
}

function closeUnlessInside(event: PointerEvent): void {
  if (event.target instanceof Node && menuElement().contains(event.target)) return;
  closeMenu();
}

function onMenuKey(event: KeyboardEvent): void {
  if (event.key === "Escape") {
    event.preventDefault();
    event.stopPropagation();
    closeMenu();
    return;
  }
  const step: number | undefined = FOCUS_STEPS[event.key];
  if (step === undefined) return;
  event.preventDefault();
  const entries: HTMLButtonElement[] = [...menuElement().querySelectorAll("button")];
  const current: number = entries.findIndex(
    (entry: HTMLButtonElement) => entry === document.activeElement,
  );
  entries[nextIndex(current, step, entries.length)]?.focus();
}
