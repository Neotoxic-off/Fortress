import { describe, expect, it } from "vitest";

import { needsReauth, pdfUrl, REAUTH_CODE } from "./api.js";

describe("pdfUrl", () => {
  it("asks the PDF viewer for no toolbar, so it shows no Save or Print button", () => {
    expect(pdfUrl("a b/c")).toBe("/api/files/a%20b%2Fc#toolbar=0");
  });
});

describe("needsReauth", () => {
  it.each<[string, number, string | null, boolean]>([
    ["a 403 with the confirmation code", 403, REAUTH_CODE, true],
    ["a 403 without a code", 403, null, false],
    ["a 403 with another code", 403, "other", false],
    ["another status with the code", 400, REAUTH_CODE, false],
  ])("is right for %s", (_: string, status: number, code: string | null, expected: boolean) => {
    expect(needsReauth(status, code)).toBe(expected);
  });
});
