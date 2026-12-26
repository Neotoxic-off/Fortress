import { afterEach, describe, expect, it } from "vitest";

import { currentSpace, enterSpace, spacePath, type Space } from "./space.js";

afterEach(() => {
  enterSpace(null);
});

describe("spacePath", () => {
  it.each<[string, Space, string]>([
    ["the vault", null, "/api/nodes"],
    ["a shared folder", "ab12", "/api/shared/ab12/nodes"],
    ["an id that is none", "../x", "/api/shared/..%2Fx/nodes"],
  ])("leads to the items of %s", (_case: string, space: Space, expected: string) => {
    expect(spacePath(space, "nodes")).toBe(expected);
  });
});

describe("currentSpace", () => {
  it("is the vault until a shared folder is entered", () => {
    const before: Space = currentSpace();
    enterSpace("ab12");
    expect([before, currentSpace()]).toEqual([null, "ab12"]);
  });
});
