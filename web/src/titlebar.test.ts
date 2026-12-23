import { describe, expect, it } from "vitest";

import {
  barCommand,
  maximizeLabel,
  type ResizeEdge,
  resizeEdge,
  type WindowCommand,
  windowMessage,
} from "./titlebar.js";

describe("windowMessage", () => {
  it.each<[WindowCommand, string]>([
    ["minimize", "window:minimize"],
    ["maximize", "window:maximize"],
    ["close", "window:close"],
    ["drag", "window:drag"],
    ["resize-se", "window:resize-se"],
  ])("names %s for the native window", (command: WindowCommand, message: string) => {
    expect(windowMessage(command)).toBe(message);
  });
});

describe("resizeEdge", () => {
  it.each<[string | undefined, ResizeEdge | null]>([
    ["n", "n"],
    ["sw", "sw"],
    ["", null],
    ["north", null],
    ["N", null],
    [undefined, null],
  ])("reads %s as %s", (value: string | undefined, edge: ResizeEdge | null) => {
    expect(resizeEdge(value)).toBe(edge);
  });
});

describe("barCommand", () => {
  it.each<[number, number, WindowCommand | null]>([
    [0, 1, "drag"],
    [0, 2, "maximize"],
    [0, 3, "drag"],
    [1, 1, null],
    [2, 2, null],
  ])(
    "with button %i pressed %i times is %s",
    (button: number, clicks: number, command: WindowCommand | null) => {
      expect(barCommand(button, clicks)).toBe(command);
    },
  );
});

describe("maximizeLabel", () => {
  it.each<[boolean, string]>([
    [true, "Restore"],
    [false, "Maximize"],
  ])("when maximized is %s reads %s", (maximized: boolean, label: string) => {
    expect(maximizeLabel(maximized)).toBe(label);
  });
});
