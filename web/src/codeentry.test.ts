import { describe, expect, it } from "vitest";

import { digitsOf } from "./codeentry.js";

describe("digitsOf", () => {
  it.each<[string, string]>([
    ["123 456", "123456"],
    ["12-34", "1234"],
    ["1234567", "123456"],
    ["no digit", ""],
    ["", ""],
  ])("reads %j as %j", (text: string, expected: string) => {
    expect(digitsOf(text)).toBe(expected);
  });
});
