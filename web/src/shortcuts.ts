import { shortcutName, type KeyPress } from "./model.js";

/** Locks the vault from anywhere in the app, the viewer and dialogs included. */
export const LOCK_SHORTCUT: string = "mod+l";

/**
 * Browser shortcuts that would save, print, show the source of or inspect a decrypted page.
 * WebView2 turns them off too (src/window.rs); this covers a runtime that ignores that setting.
 */
const BROWSER_SHORTCUTS: ReadonlySet<string> = new Set([
  "mod+s",
  "mod+shift+s",
  "mod+p",
  "mod+shift+p",
  "mod+u",
  "mod+shift+i",
  "mod+shift+j",
  "mod+shift+c",
  "f12",
]);

export type ShellShortcut = "lock" | "blocked";

/** What a key press means to the whole window, before any screen handles it. */
export function shellShortcut(press: KeyPress): ShellShortcut | null {
  const name: string = shortcutName(press);
  if (name === LOCK_SHORTCUT) return "lock";
  return BROWSER_SHORTCUTS.has(name) ? "blocked" : null;
}
