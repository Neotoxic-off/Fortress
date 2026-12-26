import { describe, expect, it } from "vitest";

import type { UpdateStatus } from "./schema.js";
import {
  downloadRatio,
  isRunning,
  statusText,
  updateAction,
  type UpdateAction,
} from "./updates.js";

const OFFER: { version: string; notes: string } = { version: "0.2.0", notes: "- Faster import" };

/** An update of 100 bytes, `doneBytes` of which arrived. */
function installing(doneBytes: number, totalBytes: number = 100): UpdateStatus {
  return { state: "installing", ...OFFER, doneBytes, totalBytes };
}

describe("updateAction", () => {
  it.each<[UpdateStatus, UpdateAction | null]>([
    [{ state: "idle" }, "check"],
    [{ state: "checking" }, null],
    [{ state: "upToDate" }, "check"],
    [{ state: "available", ...OFFER }, "install"],
    [installing(10), null],
    [{ state: "installed", ...OFFER }, "restart"],
    [{ state: "failed", message: "offline" }, "check"],
  ])("for %o is %s", (status: UpdateStatus, expected: UpdateAction | null) => {
    expect([updateAction(status), isRunning(status)]).toEqual([expected, expected === null]);
  });
});

describe("statusText", () => {
  it.each<[UpdateStatus, string, string]>([
    [{ state: "idle" }, "", ""],
    [{ state: "checking" }, "", "Checking for updates…"],
    [{ state: "upToDate" }, "", "Fortress is up to date."],
    [{ state: "available", ...OFFER }, "", "Fortress 0.2.0 is available."],
    [installing(0), "", "Downloading…"],
    [installing(40), "About 20 seconds left", "Downloading… About 20 seconds left"],
    [installing(100), "", "Installing…"],
    [{ state: "installed", ...OFFER }, "", "Fortress 0.2.0 is ready. Restart to use it."],
    [{ state: "failed", message: "Offline." }, "", "Offline."],
  ])("for %o with %j left is %j", (status: UpdateStatus, left: string, expected: string) => {
    expect(statusText(status, left)).toBe(expected);
  });
});

describe("downloadRatio", () => {
  it.each<[string, UpdateStatus, number | null]>([
    ["before the size is known", installing(0, 0), 0],
    ["halfway", installing(50), 0.5],
    ["once downloaded", installing(100), 1],
    ["without a download", { state: "available", ...OFFER }, null],
  ])("%s", (_case: string, status: UpdateStatus, expected: number | null) => {
    expect(downloadRatio(status)).toBe(expected);
  });
});
