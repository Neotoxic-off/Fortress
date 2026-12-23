import { describe, expect, it } from "vitest";

import { isPredictable, isRepeatedChunk } from "./password.js";

// The same cases as the tests of core/src/password.rs, so the hint and the server agree.
describe("isPredictable", () => {
  it.each<[string, string, boolean]>([
    ["nothing", "", true],
    ["one repeated character", "aaaaaaaaaaaaaaaa", true],
    ["a repeated character in mixed case", "aAaAaAaAaAaAaAaA", true],
    ["a rising run", "abcdefghijklmnop", true],
    ["a falling run", "987654321", true],
    ["a rising run in capitals", "ABCDEFGHIJKLMNOP", true],
    ["a run that turns", "abcdefghgfedcba1", true],
    ["five distinct characters", "abaca-dabaca-dab", true],
    ["a repeated chunk", "horse!horse!horse!", true],
    ["a repeated chunk cut short", "tulip7tulip7tul", true],
    ["a common word and a digit run", "Password1234567", true],
    ["a common word with lookalikes", "P@ssw0rd!Fortress", true],
    ["a keyboard row and a year", "qwertyuiop2024!!", true],
    ["an AZERTY row", "azertyuiopqsdfgh", true],
    ["a word, a year and repeats", "Summer1999!!!!!!", true],
    ["nine unpredictable characters", "Welcome!tulip9mo", true],
    ["a repeated emoji", "🔒🔒🔒🔒🔒🔒🔒🔒", true],
    ["ten unpredictable characters", "Welcome!tulip9moo", false],
    ["a passphrase", "correct horse battery staple", false],
    ["a passphrase with a short run", "first abc tulip moon", false],
    ["random characters", "k7#Rv2!mQ9zLp4x", false],
    ["a word among others", "my password is a tulip moon", false],
  ])("%s", (_case: string, password: string, expected: boolean) => {
    expect(isPredictable(password)).toBe(expected);
  });
});

describe("isRepeatedChunk", () => {
  it.each<[string, boolean]>([
    ["abab", true],
    ["abcab", false],
    ["a", false],
    ["abcabca", true],
  ])("%s", (text: string, expected: boolean) => {
    expect(isRepeatedChunk(Array.from(text))).toBe(expected);
  });
});
