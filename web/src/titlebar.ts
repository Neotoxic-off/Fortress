/**
 * The window has no system frame: the page draws the title bar and asks the native window
 * (src/window.rs) to minimize, maximize, close, move and resize through IPC messages.
 */

import { required } from "./dom.js";

const RESIZE_EDGES: readonly ResizeEdge[] = ["n", "s", "e", "w", "ne", "nw", "se", "sw"];
const PRIMARY_BUTTON: number = 0;
const DOUBLE_CLICK: number = 2;
const MAXIMIZED_ATTRIBUTE: string = "data-maximized";
const CAPTION_COMMANDS: readonly (readonly [string, WindowCommand])[] = [
  ["window-minimize", "minimize"],
  ["window-maximize", "maximize"],
  ["window-close", "close"],
];

export type ResizeEdge = "n" | "s" | "e" | "w" | "ne" | "nw" | "se" | "sw";
export type WindowCommand =
  "minimize" | "maximize" | "close" | "restart" | "drag" | `resize-${ResizeEdge}`;

/** The IPC message the native window reads for `command`. */
export function windowMessage(command: WindowCommand): string {
  return `window:${command}`;
}

/** The edge a resize zone names in its `data-resize`, or null for anything else. */
export function resizeEdge(value: string | undefined): ResizeEdge | null {
  return RESIZE_EDGES.find((edge: ResizeEdge) => edge === value) ?? null;
}

/**
 * A press on the bar drags the window, a second press in a row toggles maximize. The drag runs
 * a system loop that swallows the page's dblclick, so the click count of the press decides.
 */
export function barCommand(button: number, clicks: number): WindowCommand | null {
  if (button !== PRIMARY_BUTTON) return null;
  return clicks === DOUBLE_CLICK ? "maximize" : "drag";
}

export function maximizeLabel(maximized: boolean): string {
  return maximized ? "Restore" : "Maximize";
}

/** Called by the native window when the window is maximized or restored. */
export function showMaximized(maximized: boolean): void {
  document.documentElement.toggleAttribute(MAXIMIZED_ATTRIBUTE, maximized);
  required("window-maximize", HTMLButtonElement).setAttribute(
    "aria-label",
    maximizeLabel(maximized),
  );
}

export function sendToWindow(command: WindowCommand): void {
  window.ipc?.postMessage(windowMessage(command));
}

function onBarPress(event: MouseEvent): void {
  if (event.target instanceof Element && event.target.closest("button") !== null) return;
  const command: WindowCommand | null = barCommand(event.button, event.detail);
  if (command !== null) sendToWindow(command);
}

function onEdgePress(event: MouseEvent, zone: HTMLElement): void {
  const edge: ResizeEdge | null = resizeEdge(zone.dataset["resize"]);
  if (event.button === PRIMARY_BUTTON && edge !== null) sendToWindow(`resize-${edge}`);
}

export function installTitleBar(): void {
  required("titlebar", HTMLElement).addEventListener("mousedown", onBarPress);
  for (const [id, command] of CAPTION_COMMANDS) {
    required(id, HTMLButtonElement).addEventListener("click", (): void => {
      sendToWindow(command);
    });
  }
  for (const zone of document.querySelectorAll<HTMLElement>("[data-resize]")) {
    zone.addEventListener("mousedown", (event: MouseEvent): void => {
      onEdgePress(event, zone);
    });
  }
}
