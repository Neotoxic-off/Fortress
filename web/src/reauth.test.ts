import { describe, expect, it } from "vitest";

import { ApiError } from "./api.js";
import { reauthFailure } from "./reauth.js";

describe("reauthFailure", () => {
  it.each<[string, unknown, string]>([
    ["a wrong password", new ApiError(401, "Wrong password."), "That password is not right."],
    [
      "a refused Windows Hello",
      new ApiError(400, "Windows Hello did not confirm it is you."),
      "Windows Hello did not confirm it is you.",
    ],
  ])("says what failed for %s", (_: string, error: unknown, expected: string) => {
    expect(reauthFailure(error)).toBe(expected);
  });
});
