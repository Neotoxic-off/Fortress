import { describe, expect, it } from "vitest";

import type { KeyPress } from "./model.js";
import { shellShortcut, type ShellShortcut } from "./shortcuts.js";

function press(key: string, modifiers: Partial<KeyPress> = {}): KeyPress {
  return { key, ctrlKey: false, metaKey: false, shiftKey: false, altKey: false, ...modifiers };
}

describe("shellShortcut", () => {
  it.each<[string, KeyPress, ShellShortcut | null]>([
    ["Ctrl+L locks", press("l", { ctrlKey: true }), "lock"],
    ["Ctrl+L with Caps Lock on locks", press("L", { ctrlKey: true }), "lock"],
    ["Cmd+L locks", press("l", { metaKey: true }), "lock"],
    ["Ctrl+Shift+L does not lock", press("L", { ctrlKey: true, shiftKey: true }), null],
    ["L alone is typing", press("l"), null],
    ["Ctrl+S is blocked", press("s", { ctrlKey: true }), "blocked"],
    ["Ctrl+P is blocked", press("p", { ctrlKey: true }), "blocked"],
    ["Ctrl+U is blocked", press("u", { ctrlKey: true }), "blocked"],
    ["Ctrl+Shift+I is blocked", press("I", { ctrlKey: true, shiftKey: true }), "blocked"],
    ["Ctrl+Shift+J is blocked", press("J", { ctrlKey: true, shiftKey: true }), "blocked"],
    ["F12 is blocked", press("F12"), "blocked"],
    ["Ctrl+F stays with the app", press("f", { ctrlKey: true }), null],
    ["Ctrl+A stays with the app", press("a", { ctrlKey: true }), null],
    ["Ctrl+Space stays with the app's command palette", press(" ", { ctrlKey: true }), null],
  ])("%s", (_case: string, keyPress: KeyPress, expected: ShellShortcut | null) => {
    expect(shellShortcut(keyPress)).toBe(expected);
  });
});
