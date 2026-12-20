import { describe, expect, it } from "vitest";

import { pdfUrl } from "./api.js";

describe("pdfUrl", () => {
  it("asks the PDF viewer for no toolbar, so it shows no Save or Print button", () => {
    expect(pdfUrl("a b/c")).toBe("/api/files/a%20b%2Fc#toolbar=0");
  });
});
