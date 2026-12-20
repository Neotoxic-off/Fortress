import { describe, expect, it } from "vitest";

import { isStraightRun } from "./password.js";

describe("isStraightRun", () => {
  it.each<[string, string, boolean]>([
    ["one repeated character", "aaaaaaaaaaaaaaaa", true],
    ["a repeated character in mixed case", "aAaAaAaAaAaAaAaA", true],
    ["a rising run", "abcdefghijklmnop", true],
    ["a falling run", "987654321", true],
    ["a rising run in capitals", "ABCDEFGHIJKLMNOP", true],
    ["a repeated emoji", "🔒🔒🔒🔒", true],
    ["a run that turns", "abcdefghgfedcba1", false],
    ["a passphrase", "correct horse battery staple", false],
    ["a run with steps of two", "acegikmo", false],
    ["nothing", "", true],
  ])("%s", (_case: string, password: string, expected: boolean) => {
    expect(isStraightRun(password)).toBe(expected);
  });
});
