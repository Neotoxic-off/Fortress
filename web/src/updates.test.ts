import { describe, expect, it } from "vitest";

import type { UpdateStatus } from "./schema.js";
import { isRunning, noticeText, statusText } from "./updates.js";

const OFFER: { version: string; notes: string } = { version: "0.2.0", notes: "- Faster import" };

describe("noticeText", () => {
  it.each<[UpdateStatus, string | null]>([
    [{ state: "idle" }, null],
    [{ state: "checking" }, null],
    [{ state: "upToDate" }, null],
    [{ state: "failed", message: "offline" }, null],
    [{ state: "available", ...OFFER }, "Fortress 0.2.0 is available."],
    [{ state: "installing", ...OFFER }, "Installing Fortress 0.2.0…"],
    [{ state: "installed", ...OFFER }, "Fortress 0.2.0 opens the next time you start Fortress."],
  ])("for %o is %s", (status: UpdateStatus, expected: string | null) => {
    expect(noticeText(status)).toBe(expected);
  });
});

describe("statusText", () => {
  it.each<[UpdateStatus, string]>([
    [{ state: "idle" }, ""],
    [{ state: "checking" }, "Checking for updates…"],
    [{ state: "upToDate" }, "Fortress is up to date."],
    [{ state: "installing", ...OFFER }, "Downloading and checking Fortress 0.2.0…"],
    [
      { state: "failed", message: "Could not check for updates: offline." },
      "Could not check for updates: offline.",
    ],
  ])("for %o is %s", (status: UpdateStatus, expected: string) => {
    expect(statusText(status)).toBe(expected);
  });
});

describe("isRunning", () => {
  it.each<[UpdateStatus, boolean]>([
    [{ state: "checking" }, true],
    [{ state: "installing", ...OFFER }, true],
    [{ state: "available", ...OFFER }, false],
    [{ state: "installed", ...OFFER }, false],
    [{ state: "failed", message: "x" }, false],
  ])("for %o is %s", (status: UpdateStatus, expected: boolean) => {
    expect(isRunning(status)).toBe(expected);
  });
});
